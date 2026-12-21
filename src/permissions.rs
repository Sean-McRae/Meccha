//! Permission modes, allow/deny/ask rules, and safety checks.

use crate::config::{resolve_user_path, PermissionMode};
use crate::context::PermissionsSettings;
use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny(String),
    Ask(String),
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub raw: String,
    pub tool_pattern: String,
    pub specifier: Option<String>,
}

impl Rule {
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if let Some(open) = trimmed.find('(') {
            if trimmed.ends_with(')') {
                let tool = trimmed[..open].trim().to_string();
                let mut spec = trimmed[open + 1..trimmed.len() - 1].trim().to_string();
                // Legacy prefix syntax: `Bash(cargo test:*)` means `cargo test *`.
                if let Some(prefix) = spec.strip_suffix(":*") {
                    spec = format!("{prefix} *");
                }
                return Self {
                    raw: raw.to_string(),
                    tool_pattern: tool,
                    specifier: if spec.is_empty() { None } else { Some(spec) },
                };
            }
        }
        Self {
            raw: raw.to_string(),
            tool_pattern: trimmed.to_string(),
            specifier: None,
        }
    }

    pub fn matches(&self, tool: &str, input: &Value, cwd: &Path) -> bool {
        if !wildcard_match(&self.tool_pattern, tool) {
            return false;
        }
        let Some(spec) = self.specifier.as_deref() else {
            return true;
        };
        match tool {
            "Bash" => {
                let command = input.get("command").and_then(|v| v.as_str()).unwrap_or("");
                wildcard_match(spec, command.trim())
            }
            "Read" | "Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "Glob" | "Grep" => {
                let mut candidates: Vec<String> = Vec::new();
                for key in ["file_path", "notebook_path", "path"] {
                    if let Some(raw) = input.get(key).and_then(|v| v.as_str()) {
                        let resolved = resolve_user_path(raw, cwd);
                        let resolved_s = resolved.to_string_lossy().replace('\\', "/");
                        let rel_s = resolved
                            .strip_prefix(cwd)
                            .ok()
                            .map(|p| p.to_string_lossy().replace('\\', "/"))
                            .unwrap_or_else(|| resolved_s.clone());
                        candidates.push(raw.replace('\\', "/"));
                        candidates.push(resolved_s);
                        candidates.push(rel_s.clone());
                        candidates.push(format!("/{rel_s}"));
                    }
                }
                if tool == "Glob" || tool == "Grep" {
                    if let Some(pattern) = input.get("pattern").and_then(|v| v.as_str()) {
                        candidates.push(pattern.to_string());
                    }
                    if let Some(glob) = input.get("glob").and_then(|v| v.as_str()) {
                        candidates.push(glob.to_string());
                    }
                }
                let expanded_spec = expand_tilde(spec);
                let normalized_spec = expanded_spec.replace('\\', "/").trim_start_matches("./").to_string();
                let stripped_spec = normalized_spec.strip_prefix('/').unwrap_or(&normalized_spec);
                candidates.iter().any(|candidate| {
                    wildcard_match(&normalized_spec, candidate.trim_start_matches('/'))
                        || wildcard_match(stripped_spec, candidate.trim_start_matches('/'))
                        || wildcard_match(spec, candidate)
                })
            }
            "WebFetch" => {
                let url = input.get("url").and_then(|v| v.as_str()).unwrap_or("");
                if let Some(domain) = spec.strip_prefix("domain:") {
                    let host = url_host(url);
                    host == domain || host.ends_with(&format!(".{domain}"))
                } else {
                    wildcard_match(spec, url)
                }
            }
            "Agent" => {
                let agent = input
                    .get("subagent_type")
                    .or_else(|| input.get("subagentType"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                wildcard_match(spec, agent)
            }
            "Skill" => {
                let skill = input.get("skill").and_then(|v| v.as_str()).unwrap_or("");
                wildcard_match(spec, skill)
            }
            _ => {
                // Unknown tools with a specifier: match the compact input string.
                wildcard_match(spec, &input.to_string())
            }
        }
    }
}

fn expand_tilde(spec: &str) -> String {
    if spec == "~" {
        return crate::config::home_dir().to_string_lossy().to_string();
    }
    if let Some(rest) = spec.strip_prefix("~/") {
        return crate::config::home_dir().join(rest).to_string_lossy().to_string();
    }
    spec.to_string()
}

fn url_host(url: &str) -> String {
    let without_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let authority = without_scheme.split('/').next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let mut regex = String::from("^");
    for ch in pattern.chars() {
        match ch {
            '*' => regex.push_str(".*"),
            '?' => regex.push('.'),
            other => regex.push_str(&regex::escape(&other.to_string())),
        }
    }
    regex.push('$');
    Regex::new(&format!("(?s){regex}"))
        .map(|re| re.is_match(text))
        .unwrap_or(false)
}

fn is_edit_tool(tool: &str) -> bool {
    matches!(tool, "Write" | "Edit" | "MultiEdit" | "NotebookEdit")
}

fn is_clearly_read_only_tool(tool: &str, input: &Value) -> bool {
    match tool {
        "Read" | "Glob" | "Grep" | "BashOutput" | "WebFetch" | "WebSearch" | "TodoWrite" | "TaskCreate"
        | "TaskGet" | "TaskList" | "TaskUpdate" | "TaskStop" | "GoalUpdate" | "Skill" | "ToolSearch" | "EnterPlanMode"
        | "ExitPlanMode" | "AskUserQuestion" | "ListMcpResourcesTool" | "ReadMcpResourceTool" => true,
        "Agent" => {
            let agent = input
                .get("subagent_type")
                .and_then(|v| v.as_str())
                .unwrap_or("general-purpose");
            matches!(agent, "Explore" | "Plan" | "file-picker" | "code-reviewer" | "ux-reviewer" | "researcher")
        }
        "Bash" => {
            let command = input.get("command").and_then(|v| v.as_str()).unwrap_or("");
            is_read_only_bash(command)
        }
        _ => false,
    }
}

pub fn is_read_only_bash(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.contains("$(") || trimmed.contains('`') || trimmed.contains("<<") {
        return false;
    }
    // Split simple command lists. Any output redirection means a write.
    let segments = trimmed.split("&&").flat_map(|s| s.split("||")).flat_map(|s| s.split(';'));
    let mut saw_segment = false;
    for segment in segments {
        for piece in segment.split('|') {
            let piece = piece.trim();
            if piece.is_empty() {
                continue;
            }
            saw_segment = true;
            if piece.contains('>') || piece.contains('<') {
                // Allow harmless stderr suppression.
                if !piece.replace("2>/dev/null", "").contains(['>', '<']) {
                    // continue, still check command
                } else {
                    return false;
                }
            }
            let cleaned = piece.replace("2>/dev/null", "");
            let words: Vec<&str> = cleaned.split_whitespace().collect();
            if words.is_empty() {
                continue;
            }
            let cmd = words[0].trim_start_matches('(');
            if cmd.starts_with("cd") || cmd == "true" || cmd == "false" || cmd == "test" || cmd == "[" {
                continue;
            }
            let safe = matches!(
                cmd,
                "ls" | "pwd" | "cat" | "head" | "tail" | "wc" | "echo" | "printf" | "rg" | "grep"
                    | "egrep" | "fgrep" | "stat" | "file" | "du" | "df" | "which" | "whereis"
                    | "date" | "uname" | "whoami" | "id" | "env" | "printenv" | "basename" | "dirname"
                    | "realpath" | "readlink" | "sort" | "uniq" | "cut" | "awk" | "sed" | "tr"
            );
            if safe {
                continue;
            }
            if cmd == "find" {
                if words.iter().any(|w| matches!(*w, "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir" | "-fprint" | "-fls")) {
                    return false;
                }
                continue;
            }
            if cmd == "git" {
                let sub = words.get(1).copied().unwrap_or("");
                let safe_git = matches!(
                    sub,
                    "status" | "diff" | "log" | "show" | "branch" | "rev-parse" | "ls-files"
                        | "grep" | "blame" | "describe" | "remote" | "tag" | "config" | "shortlog"
                );
                // `git branch -D`, `git config --unset`, `git remote remove` mutate.
                if sub == "branch" && words.iter().any(|w| matches!(*w, "-d" | "-D" | "-m" | "-M" | "-c" | "-C")) {
                    return false;
                }
                if sub == "config" && words.iter().any(|w| w.starts_with("--unset") || *w == "--replace-all" || w.starts_with("--add")) {
                    return false;
                }
                if sub == "remote" && !matches!(words.get(2).copied(), None | Some("-v") | Some("show") | Some("get-url")) {
                    return false;
                }
                if sub == "tag" && words.iter().any(|w| matches!(*w, "-d" | "-a" | "-f")) {
                    return false;
                }
                if safe_git {
                    continue;
                }
            }
            if cmd == "sed" {
                let reads_only = words.iter().any(|w| *w == "-n" || w.starts_with('-') && w.contains('n'));
                let writes = words.iter().any(|w| *w == "-i" || w.starts_with("-i"));
                if reads_only && !writes {
                    continue;
                }
                return false;
            }
            return false;
        }
    }
    saw_segment || true
}

pub fn catastrophic_reason(tool: &str, input: &Value) -> Option<&'static str> {
    if tool != "Bash" {
        return None;
    }
    let command = input.get("command").and_then(|v| v.as_str()).unwrap_or("");
    let normalized: String = command.split_whitespace().collect::<Vec<_>>().join(" ");
    let compact = normalized.to_ascii_lowercase();
    let patterns = [
        ("rm -rf /", "recursive removal of the filesystem root"),
        ("rm -fr /", "recursive removal of the filesystem root"),
        ("rm -rf /*", "recursive removal of the filesystem root"),
        ("rm -rf ~", "recursive removal of the home directory"),
        ("rm -rf $home", "recursive removal of the home directory"),
        ("rm -rf --no-preserve-root", "recursive removal of the filesystem root"),
        ("mkfs.", "filesystem formatting"),
        (":(){ :|:& };:", "fork bomb"),
        ("shutdown", "system shutdown"),
        ("reboot", "system reboot"),
        ("halt", "system halt"),
        ("poweroff", "system power off"),
        ("chmod -r 777 /", "changing permissions on the filesystem root"),
    ];
    for (needle, reason) in patterns {
        if compact == needle || compact.starts_with(&format!("{needle} ")) || (needle.ends_with('/') && compact.contains(needle)) {
            return Some(reason);
        }
    }
    if (compact.starts_with("dd ") || compact.contains(" dd ")) && compact.contains("of=/dev/") {
        return Some("overwriting a block device");
    }
    if (compact.contains("curl ") || compact.contains("wget ")) && compact.contains("| sh") {
        return Some("piping a downloaded script directly into a shell");
    }
    None
}

pub fn permission_target(tool: &str, input: &Value) -> String {
    let detail = match tool {
        "Bash" => input.get("command").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => input
            .get("file_path")
            .or_else(|| input.get("notebook_path"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        "Glob" | "Grep" => input
            .get("pattern")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        "WebFetch" => input.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        "WebSearch" => input.get("query").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        "Agent" => format!(
            "{}: {}",
            input.get("subagent_type").and_then(|v| v.as_str()).unwrap_or("general-purpose"),
            input.get("description").and_then(|v| v.as_str()).unwrap_or("")
        ),
        "Skill" => input.get("skill").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        _ => String::new(),
    };
    let detail = detail.replace('\n', " ");
    if detail.chars().count() > 100 {
        format!("{}…", detail.chars().take(100).collect::<String>())
    } else {
        detail
    }
}

pub struct PermissionEngine {
    pub mode: RwLock<PermissionMode>,
    allow: Vec<Rule>,
    deny: Vec<Rule>,
    ask: Vec<Rule>,
    pub cwd: PathBuf,
    additional_dirs: Vec<PathBuf>,
    session_allowed: Mutex<HashSet<String>>,
    pub interactive: bool,
}

impl PermissionEngine {
    pub fn new(
        cwd: PathBuf,
        mut additional_dirs: Vec<PathBuf>,
        mode: PermissionMode,
        interactive: bool,
        settings: &PermissionsSettings,
        allowed_cli: &[String],
        disallowed_cli: &[String],
    ) -> Self {
        let mut allow: Vec<Rule> = settings.allow.iter().map(|s| Rule::parse(s)).collect();
        allow.extend(allowed_cli.iter().map(|s| Rule::parse(s)));
        let mut deny: Vec<Rule> = settings.deny.iter().map(|s| Rule::parse(s)).collect();
        deny.extend(disallowed_cli.iter().map(|s| Rule::parse(s)));
        let ask: Vec<Rule> = settings.ask.iter().map(|s| Rule::parse(s)).collect();
        for raw in &settings.additional_directories {
            let p = resolve_user_path(raw, &cwd);
            if !additional_dirs.contains(&p) {
                additional_dirs.push(p);
            }
        }
        Self {
            mode: RwLock::new(mode),
            allow,
            deny,
            ask,
            cwd,
            additional_dirs,
            session_allowed: Mutex::new(HashSet::new()),
            interactive,
        }
    }

    pub fn child(&self, mode: PermissionMode) -> Self {
        let effective = if *self.mode.read().unwrap() == PermissionMode::Plan {
            PermissionMode::Plan
        } else {
            mode
        };
        Self {
            mode: RwLock::new(effective),
            allow: self.allow.clone(),
            deny: self.deny.clone(),
            ask: self.ask.clone(),
            cwd: self.cwd.clone(),
            additional_dirs: self.additional_dirs.clone(),
            session_allowed: Mutex::new(HashSet::new()),
            interactive: false,
        }
    }

    pub fn current_mode(&self) -> PermissionMode {
        *self.mode.read().unwrap()
    }

    pub fn set_mode(&self, mode: PermissionMode) {
        *self.mode.write().unwrap() = mode;
    }

    pub fn within_workspace(&self, path: &Path) -> bool {
        let resolved = crate::config::normalize_path(path);
        if resolved.starts_with(&self.cwd) {
            return true;
        }
        self.additional_dirs.iter().any(|dir| resolved.starts_with(dir))
    }

    fn session_key(tool: &str, input: &Value) -> String {
        let detail = match tool {
            "Bash" => input.get("command").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => input
                .get("file_path")
                .or_else(|| input.get("notebook_path"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            "WebFetch" => input.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            "Agent" => input.get("subagent_type").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            "Skill" => input.get("skill").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            _ => serde_json::to_string(input).unwrap_or_default(),
        };
        format!("{tool}\0{detail}")
    }

    pub fn remember_session(&self, tool: &str, input: &Value) {
        self.session_allowed.lock().unwrap().insert(Self::session_key(tool, input));
    }

    pub fn check(&self, tool: &str, input: &Value) -> Decision {
        let mode = self.current_mode();

        if let Some(rule) = self.deny.iter().find(|r| r.matches(tool, input, &self.cwd)) {
            return Decision::Deny(format!("denied by rule `{}`", rule.raw));
        }
        if let Some(reason) = catastrophic_reason(tool, input) {
            return Decision::Deny(format!("blocked dangerous command: {reason}"));
        }
        if let Some(rule) = self.ask.iter().find(|r| r.matches(tool, input, &self.cwd)) {
            return Decision::Ask(format!("ask rule `{}`", rule.raw));
        }
        if mode == PermissionMode::Plan {
            if is_edit_tool(tool) {
                return Decision::Deny(
                    "plan mode does not allow file edits. Present a plan and exit plan mode first."
                        .to_string(),
                );
            }
            if tool == "Bash" {
                let command = input.get("command").and_then(|v| v.as_str()).unwrap_or("");
                if !is_read_only_bash(command) {
                    return Decision::Deny(
                        "plan mode only allows read-only shell commands.".to_string(),
                    );
                }
                return Decision::Allow;
            }
            if tool == "Agent" {
                let agent = input
                    .get("subagent_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("general-purpose");
                if matches!(agent, "Explore" | "Plan" | "file-picker" | "code-reviewer" | "ux-reviewer" | "researcher") {
                    return Decision::Allow;
                }
                return Decision::Deny(
                    "plan mode only allows read-only subagents (Explore, Plan, file-picker, code-reviewer, ux-reviewer, researcher)."
                        .to_string(),
                );
            }
            if tool == "ExitPlanMode" {
                return Decision::Ask(
                    "approve the plan and leave plan mode".to_string(),
                );
            }
            if is_clearly_read_only_tool(tool, input) {
                return Decision::Allow;
            }
            return Decision::Deny(format!("plan mode does not allow {tool}"));
        }
        if mode == PermissionMode::BypassPermissions {
            return Decision::Allow;
        }
        if let Some(_rule) = self.allow.iter().find(|r| r.matches(tool, input, &self.cwd)) {
            return Decision::Allow;
        }
        let key = Self::session_key(tool, input);
        if self.session_allowed.lock().unwrap().contains(&key) {
            return Decision::Allow;
        }
        match mode {
            PermissionMode::AcceptEdits if is_edit_tool(tool) => {
                let path_raw = input
                    .get("file_path")
                    .or_else(|| input.get("notebook_path"))
                    .and_then(|v| v.as_str());
                if let Some(raw) = path_raw {
                    let path = resolve_user_path(raw, &self.cwd);
                    if self.within_workspace(&path) {
                        return Decision::Allow;
                    }
                    return Decision::Ask(format!(
                        "write outside the working directory: {}",
                        path.display()
                    ));
                }
                Decision::Ask(format!("{} requires approval", tool))
            }
            PermissionMode::AcceptEdits | PermissionMode::Default => {
                if is_clearly_read_only_tool(tool, input) {
                    Decision::Allow
                } else {
                    Decision::Ask(format!("{} requires approval", tool))
                }
            }
            PermissionMode::DontAsk => {
                if is_clearly_read_only_tool(tool, input) {
                    Decision::Allow
                } else {
                    Decision::Deny(format!(
                        "{} needs approval, but permission mode is dontAsk",
                        tool
                    ))
                }
            }
            PermissionMode::Plan | PermissionMode::BypassPermissions => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn engine(mode: PermissionMode) -> PermissionEngine {
        PermissionEngine::new(
            PathBuf::from("/work/project"),
            vec![],
            mode,
            false,
            &PermissionsSettings::default(),
            &[],
            &[],
        )
    }

    #[test]
    fn read_tools_are_auto_allowed_but_writes_ask() {
        let e = engine(PermissionMode::Default);
        assert_eq!(e.check("Read", &json!({"file_path": "src/main.rs"})), Decision::Allow);
        assert!(matches!(e.check("Write", &json!({"file_path": "src/main.rs"})), Decision::Ask(_)));
        assert!(matches!(e.check("Bash", &json!({"command": "cargo test"})), Decision::Ask(_)));
        assert_eq!(e.check("Bash", &json!({"command": "git status"})), Decision::Allow);
    }

    #[test]
    fn rules_allow_and_deny_specific_commands() {
        let mut settings = PermissionsSettings::default();
        settings.allow = vec!["Bash(cargo test *)".into(), "Read(src/**)".into()];
        settings.deny = vec!["Bash(rm *)".into()];
        let e = PermissionEngine::new(
            PathBuf::from("/work/project"),
            vec![],
            PermissionMode::Default,
            false,
            &settings,
            &[],
            &[],
        );
        assert_eq!(e.check("Bash", &json!({"command": "cargo test --all"})), Decision::Allow);
        assert!(matches!(e.check("Bash", &json!({"command": "cargo build"})), Decision::Ask(_)));
        assert!(matches!(e.check("Bash", &json!({"command": "rm -rf build"})), Decision::Deny(_)));
        assert_eq!(e.check("Read", &json!({"file_path": "src/lib.rs"})), Decision::Allow);
    }

    #[test]
    fn plan_mode_blocks_edits_and_mutating_shell() {
        let e = engine(PermissionMode::Plan);
        assert!(matches!(e.check("Write", &json!({"file_path": "a.txt"})), Decision::Deny(_)));
        assert!(matches!(e.check("Bash", &json!({"command": "touch x"})), Decision::Deny(_)));
        assert_eq!(e.check("Bash", &json!({"command": "ls -la"})), Decision::Allow);
        assert_eq!(
            e.check("Agent", &json!({"subagent_type": "Explore", "description": "x"})),
            Decision::Allow
        );
        assert!(matches!(
            e.check("Agent", &json!({"subagent_type": "general-purpose", "description": "x"})),
            Decision::Deny(_)
        ));
    }

    #[test]
    fn bypass_still_blocks_catastrophic_and_denied() {
        let mut settings = PermissionsSettings::default();
        settings.deny = vec!["Bash(curl *)".into()];
        let e = PermissionEngine::new(
            PathBuf::from("/work/project"),
            vec![],
            PermissionMode::BypassPermissions,
            false,
            &settings,
            &[],
            &[],
        );
        assert!(matches!(e.check("Bash", &json!({"command": "rm -rf /"})), Decision::Deny(_)));
        assert!(matches!(e.check("Bash", &json!({"command": "curl http://x"})), Decision::Deny(_)));
        assert_eq!(e.check("Write", &json!({"file_path": "a.txt"})), Decision::Allow);
    }

    #[test]
    fn accept_edits_only_auto_allows_inside_workspace() {
        let e = engine(PermissionMode::AcceptEdits);
        assert_eq!(e.check("Edit", &json!({"file_path": "src/a.rs"})), Decision::Allow);
        assert!(matches!(e.check("Edit", &json!({"file_path": "/etc/passwd"})), Decision::Ask(_)));
    }
}
