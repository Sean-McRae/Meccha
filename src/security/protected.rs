//! Protected paths (U6, fixes V4): Meccha's own control plane and files
//! that other programs execute or obey on their own (git hooks and config,
//! package-manager config, IDE tasks, CI workflows, shell rc files).
//!
//! These are never auto-allowed by `acceptEdits`, by "allow all edits this
//! session", or through a shell redirect: they ask (attended) or are held
//! (unattended), with the reason. Capability is kept: one approval, an
//! explicit rule that names the path (`Edit(.github/workflows/**)`), or a
//! per-file session grant allows them, and bypass mode the user chose
//! allows them as before.

use std::path::Path;

/// `path` from `base` with forward slashes, in small letters where capital
/// and small ones name the same file.
fn inside(path: &Path, base: &Path) -> Option<String> {
    if !meccha_sys::path::ANY_CASE {
        return path.strip_prefix(base).ok().map(|rel| rel.to_string_lossy().replace('\\', "/"));
    }
    let lower = |p: &Path| std::path::PathBuf::from(p.to_string_lossy().to_lowercase());
    lower(path).strip_prefix(lower(base)).ok().map(|rel| rel.to_string_lossy().replace('\\', "/"))
}

/// Within Meccha's settings folder; from an incognito session also within the
/// person's real one.
fn in_settings(path: &Path) -> Option<String> {
    inside(path, &crate::config::config_dir()).or_else(|| inside(path, &crate::config::normalize_path(&crate::incognito::from()?)))
}

/// Why `path` is protected, or `None`. `cwd` is the workspace root.
pub fn reason(path: &Path, cwd: &Path) -> Option<&'static str> {
    reason_with(path, cwd, crate::security::gitcfg::hooks_dir(cwd).as_deref())
}

/// The same for a caller with many paths, who looked up the folder of the
/// repository's hooks once.
fn reason_with(path: &Path, cwd: &Path, hooks: Option<&Path>) -> Option<&'static str> {
    let path = crate::config::normalize_path(path);
    let home = crate::config::home_dir();
    if let Some(rel) = in_settings(&path) {
        if !matches!(rel.split('/').next(), Some("projects" | "daemon")) {
            return Some("Meccha's own settings and permissions");
        }
    }
    let rel = inside(&path, cwd);
    if let Some(rel) = inside(&path, &home) {
        let home_files = [
            ".bashrc", ".bash_profile", ".bash_login", ".bash_logout", ".zshrc", ".zprofile", ".zshenv", ".zlogin", ".profile",
            ".gitconfig", ".config/git/config", ".npmrc", ".pypirc", ".netrc", ".git-credentials", ".ripgreprc", ".inputrc",
        ];
        if home_files.contains(&rel.as_str()) {
            return Some("your shell and tools read it on their own");
        }
        if rel.starts_with(".ssh/") || rel.starts_with(".config/autostart/") || rel.starts_with(".config/systemd/") {
            return Some("your login and services use it on their own");
        }
        if cfg!(windows) && (rel.contains("documents/powershell/") || rel.contains("documents/windowspowershell/") || rel.contains("/start menu/programs/startup/")) {
            return Some("PowerShell or your login runs it on its own");
        }
    }
    let rel = rel?;
    let rel = rel.trim_start_matches("./");
    let name = rel.rsplit('/').next().unwrap_or(rel);
    // In this folder or any below it: a project may hold others.
    let below = |dir: &str| format!("/{rel}/").contains(&format!("/{dir}/"));
    let same = |own: &str, name: &str| own == name || meccha_sys::path::ANY_CASE && own.eq_ignore_ascii_case(name);
    // Meccha's control plane.
    if ["MECCHA.md", "MECCHA.local.md", "AGENTS.md"].iter().any(|n| same(n, name)) && !rel.contains("/.meccha/memory") {
        return Some("instructions Meccha loads into every session");
    }
    if let Some(inner) = rel.strip_prefix(".meccha/").or_else(|| rel.rsplit_once("/.meccha/").map(|(_, inner)| inner)) {
        if inner.starts_with("settings") && inner.ends_with(".json") || inner == "mcp.json" {
            return Some("Meccha's project settings (hooks, MCP servers, permissions)");
        }
        for dir in ["agents", "skills", "commands", "rules"] {
            if inner == dir || inner.starts_with(&format!("{dir}/")) {
                return Some("Meccha's project agents, skills, commands and rules");
            }
        }
        if same("MECCHA.md", inner) || inner == "lessons.jsonl" {
            return Some("instructions Meccha loads into every session");
        }
    }
    if name == ".mcp.json" {
        return Some("MCP servers other tools start on their own");
    }
    // Git: commands run what these name, in a repository inside this one too.
    let git = |rest: &str| rest == "config" || rest.starts_with("config.") || rest == "hooks" || rest.starts_with("hooks/") || rest == "info" || rest.starts_with("info/");
    if rel.strip_prefix(".git/").or_else(|| rel.rsplit_once("/.git/").map(|(_, rest)| rest)).is_some_and(|rest| git(rest) || rest.rsplit_once("modules/").is_some_and(|(_, sub)| sub.split_once('/').is_some_and(|(_, rest)| git(rest)))) || name == ".gitmodules" {
        return Some("git runs the commands these name");
    }
    // As a file it says where the repository is.
    if name == ".git" && !path.is_dir() {
        return Some("git runs the commands of the repository it names");
    }
    if below(".husky") || below(".githooks") || hooks.is_some_and(|dir| path.starts_with(dir)) {
        return Some("git runs it by itself");
    }
    // Shell, env and package managers.
    if name == ".envrc" {
        return Some("direnv runs it when you enter the folder");
    }
    let template = matches!(name, ".env.example" | ".env.sample" | ".env.template" | ".env.dist");
    if (name == ".env" || name.starts_with(".env.")) && !template {
        return Some("environment values programs load on their own");
    }
    if below(".cargo") && name.starts_with("config") || matches!(name, ".npmrc" | ".yarnrc" | ".yarnrc.yml" | "pip.conf" | ".pypirc" | ".ripgreprc") {
        return Some("package managers and tools run what it names");
    }
    // IDEs, containers, CI.
    if below(".vscode") || below(".idea") || below(".devcontainer") || name == ".devcontainer.json" || name.ends_with(".code-workspace") {
        return Some("your editor runs tasks and extensions it names");
    }
    if below(".github/workflows") || below(".github/actions") || below(".circleci") || matches!(name, ".gitlab-ci.yml" | "Jenkinsfile" | "azure-pipelines.yml" | ".pre-commit-config.yaml") {
        return Some("CI or git hooks run it by themselves");
    }
    // What other coding tools load and run on their own.
    if meccha_plugins::formats::OTHER_SETTINGS.iter().any(|folder| below(folder)) && !name.ends_with(".md") {
        return Some("another coding tool runs the commands it names");
    }
    None
}

/// What Meccha itself is allowed and what it starts: its settings, not the
/// skills, agents, commands and rules beside them, which are work like other.
/// Full autonomy holds by these, so it does not reach them.
pub fn own_settings(path: &Path) -> bool {
    let path = crate::config::normalize_path(path);
    if let Some(rel) = in_settings(&path) {
        return !rel.ends_with(".md") && !matches!(rel.split('/').next(), Some("projects" | "daemon" | "skills" | "agents" | "commands" | "rules"));
    }
    let path = path.to_string_lossy().replace('\\', "/");
    let path = if meccha_sys::path::ANY_CASE { path.to_lowercase() } else { path };
    path.rsplit_once("/.meccha/").is_some_and(|(_, name)| name == "mcp.json" || name.starts_with("settings") && name.ends_with(".json"))
}

/// A protected file that runs, or that names what runs, without anyone
/// starting it. The rest (`.env`) only holds values: a build that writes
/// one is not stopped for it.
pub fn runs_by_itself(path: &Path, cwd: &Path) -> bool {
    runs_by_itself_with(path, cwd, crate::security::gitcfg::hooks_dir(cwd).as_deref())
}

pub fn runs_by_itself_with(path: &Path, cwd: &Path, hooks: Option<&Path>) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    reason_with(path, cwd, hooks).is_some() && !(name == ".git" || name == ".env" || name.starts_with(".env."))
}

/// Harness files a shell redirect must never write (the file tools have
/// their own guard): episode logs, registers, the subagent inbox, usage.
pub fn harness_file(path: &Path, cwd: &Path) -> bool {
    let path = crate::config::normalize_path(path);
    let Some(inner) = inside(&path, &cwd.join(".meccha")).or_else(|| inside(&path, &crate::memory::own::dir(cwd))) else { return false };
    let Some((store, rest)) = inner.split_once('/') else { return false };
    store.starts_with("memory") && (rest.starts_with("episodes") || rest.starts_with("registers") || rest.starts_with("inbox") || rest == ".usage.json" || rest.starts_with("decisions"))
}

/// An allow rule "names" a protected path when its specifier is more than a
/// bare wildcard (`Edit(.git/config)`, `Write(.github/workflows/**)`); a
/// catch-all such as `Edit(**)` or bare `Edit` does not.
pub fn rule_names_path(rule: &crate::permissions::Rule) -> bool {
    rule.specifier
        .as_deref()
        .map(|spec| spec.trim_matches(|c| matches!(c, '*' | '/' | '.' | '?')).chars().any(|c| c.is_alphanumeric()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn the_control_plane_and_auto_executed_config_are_protected() {
        let cwd = PathBuf::from("/work/repo");
        for rel in [
            ".meccha/settings.json",
            ".meccha/settings.local.json",
            ".meccha/mcp.json",
            ".meccha/agents/Explore.md",
            ".meccha/skills/x/SKILL.md",
            ".meccha/rules/style.md",
            "MECCHA.md",
            "sub/AGENTS.md",
            ".git/config",
            ".git/hooks/pre-commit",
            ".gitmodules",
            ".envrc",
            ".env",
            ".env.production",
            ".cargo/config.toml",
            ".npmrc",
            ".vscode/tasks.json",
            "x.code-workspace",
            ".devcontainer/devcontainer.json",
            ".github/workflows/ci.yml",
            "sub/.git/hooks/pre-push",
            "sub/.git/config",
            "sub/.git",
            ".git/modules/lib/hooks/post-checkout",
            "sub/.vscode/tasks.json",
            "sub/.cargo/config.toml",
            "sub/.meccha/settings.json",
            ".husky/pre-commit",
        ] {
            assert!(reason(&cwd.join(rel), &cwd).is_some(), "{rel}");
        }
        for rel in meccha_plugins::formats::OTHER_SETTING_FILES {
            assert!(reason(&cwd.join(rel), &cwd).is_some(), "{rel}");
        }
        for rel in ["src/main.rs", "README.md", ".gitignore", ".meccha/memory/notes/a.md", "docs/env.md", ".github/ISSUE_TEMPLATE.md", ".git/index", ".git/refs/heads/x", "src/config.toml", "hooks/use.ts", ".github/dependabot.yml"] {
            assert!(reason(&cwd.join(rel), &cwd).is_none(), "{rel}");
        }
        assert!(harness_file(&cwd.join(".meccha/memory/episodes/2026-12/s.jsonl"), &cwd));
        assert!(!harness_file(&cwd.join(".meccha/memory/notes/a.md"), &cwd));
        assert!(reason(&crate::config::home_dir().join(".bashrc"), &cwd).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn capitals_do_not_get_around_the_protection() {
        let cwd = PathBuf::from("C:/Work/Repo");
        for path in ["c:/work/repo/.Meccha/Settings.json", "C:/WORK/REPO/mecCHA.md", "C:/Work/Repo/.GIT/hooks/pre-commit", "C:\\Work\\Repo\\.ENV"] {
            assert!(reason(Path::new(path), &cwd).is_some(), "{path}");
        }
        assert!(harness_file(Path::new("C:/work/repo/.meccha/Memory/Episodes/x.jsonl"), &cwd));
        let profile = crate::config::home_dir().join("Documents/WindowsPowerShell/profile.ps1");
        assert!(reason(&profile, &cwd).is_some());
    }
}
