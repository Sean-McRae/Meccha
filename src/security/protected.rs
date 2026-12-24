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

/// Why `path` is protected, or `None`. `cwd` is the workspace root.
pub fn reason(path: &Path, cwd: &Path) -> Option<&'static str> {
    let path = crate::config::normalize_path(path);
    let home = crate::config::home_dir();
    if let Ok(rel) = path.strip_prefix(crate::config::config_dir()) {
        let first = rel.components().next().map(|c| c.as_os_str().to_string_lossy().to_string()).unwrap_or_default();
        if !matches!(first.as_str(), "projects" | "daemon") {
            return Some("Meccha's own settings and permissions");
        }
    }
    let rel = path.strip_prefix(cwd).ok();
    if let Ok(rel) = path.strip_prefix(&home) {
        let rel = rel.to_string_lossy().replace('\\', "/");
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
    }
    let rel = rel?.to_string_lossy().replace('\\', "/");
    let rel = rel.trim_start_matches("./");
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let under = |dir: &str| rel == dir || rel.starts_with(&format!("{dir}/"));
    // Meccha's control plane.
    if matches!(name, "MECCHA.md" | "MECCHA.local.md" | "AGENTS.md") && !rel.contains("/.meccha/memory") {
        return Some("instructions Meccha loads into every session");
    }
    if let Some(inner) = rel.strip_prefix(".meccha/") {
        if inner.starts_with("settings") && inner.ends_with(".json") || inner == "mcp.json" {
            return Some("Meccha's project settings (hooks, MCP servers, permissions)");
        }
        for dir in ["agents", "skills", "commands", "rules"] {
            if inner == dir || inner.starts_with(&format!("{dir}/")) {
                return Some("Meccha's project agents, skills, commands and rules");
            }
        }
        if inner == "MECCHA.md" || inner == "lessons.jsonl" {
            return Some("instructions Meccha loads into every session");
        }
    }
    if rel == ".mcp.json" {
        return Some("MCP servers other tools start on their own");
    }
    // Git: commands run what these name.
    if rel == ".git/config" || under(".git/hooks") || under(".git/info") || rel == ".gitmodules" {
        return Some("git runs the commands these name");
    }
    // Shell, env and package managers.
    if rel == ".envrc" || name == ".envrc" {
        return Some("direnv runs it when you enter the folder");
    }
    let template = matches!(name, ".env.example" | ".env.sample" | ".env.template" | ".env.dist");
    if (name == ".env" || name.starts_with(".env.")) && !template {
        return Some("environment values programs load on their own");
    }
    if under(".cargo") && name.starts_with("config") || matches!(name, ".npmrc" | ".yarnrc" | ".yarnrc.yml" | "pip.conf" | ".pypirc" | ".ripgreprc") {
        return Some("package managers and tools run what it names");
    }
    // IDEs, containers, CI.
    if under(".vscode") || under(".idea") || under(".devcontainer") || name.ends_with(".code-workspace") {
        return Some("your editor runs tasks and extensions it names");
    }
    if under(".github/workflows") || rel == ".gitlab-ci.yml" || under(".circleci") {
        return Some("CI runs it with the repository's secrets");
    }
    None
}

/// Harness files a shell redirect must never write (the file tools have
/// their own guard): episode logs, registers, the subagent inbox, usage.
pub fn harness_file(path: &Path, cwd: &Path) -> bool {
    let Ok(rel) = crate::config::normalize_path(path).strip_prefix(cwd).map(Path::to_path_buf) else { return false };
    let rel = rel.to_string_lossy().replace('\\', "/");
    let Some(inner) = rel.strip_prefix(".meccha/") else { return false };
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
        ] {
            assert!(reason(&cwd.join(rel), &cwd).is_some(), "{rel}");
        }
        for rel in ["src/main.rs", "README.md", ".gitignore", ".meccha/memory/notes/a.md", "docs/env.md", ".github/ISSUE_TEMPLATE.md"] {
            assert!(reason(&cwd.join(rel), &cwd).is_none(), "{rel}");
        }
        assert!(harness_file(&cwd.join(".meccha/memory/episodes/2026-12/s.jsonl"), &cwd));
        assert!(!harness_file(&cwd.join(".meccha/memory/notes/a.md"), &cwd));
        assert!(reason(&crate::config::home_dir().join(".bashrc"), &cwd).is_some());
    }
}
