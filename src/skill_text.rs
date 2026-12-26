//! What a skill or command says when it is opened: the words given with it
//! in their places, and the output of the commands its maker put into it
//! (`` !`command` ``, or a block opened with ```` ```! ````) where they
//! stand. A command runs only now, under the same rules, hooks and
//! questions as one the model runs itself; installing or listing a skill
//! runs nothing. The format is the public one other agents use.

use crate::context::{CommandDef, PluginPart, Skill};
use crate::tools::ToolContext;
use serde_json::json;
use std::path::Path;

#[derive(Debug, PartialEq)]
enum Part<'a> {
    Text(&'a str),
    Command(&'a str),
}

/// The text and the commands in it, in order. `!` starts one only at the
/// beginning of a line or after a space.
fn parts(body: &str) -> Vec<Part<'_>> {
    let mut out = Vec::new();
    let (mut from, mut at) = (0, 0);
    while let Some(found) = body[at..].find('!').map(|i| at + i) {
        at = found + 1;
        let before = &body[..found];
        let hit = if let Some(open) = before.strip_suffix("```").filter(|b| b.is_empty() || b.ends_with('\n')) {
            // ```! … ``` with the commands on the lines between.
            body[at..].find("\n```").filter(|_| body[at..].starts_with(['\n', '\r'])).map(|end| (open.len(), at..at + end, at + end + 4))
        } else if (before.is_empty() || before.ends_with(char::is_whitespace)) && body[at..].starts_with('`') && !body[at..].starts_with("``") {
            let inner = at + 1;
            body[inner..].find('`').filter(|end| !body[inner..inner + end].contains('\n')).map(|end| (found, inner..inner + end, inner + end + 1))
        } else {
            None
        };
        if let Some((start, command, end)) = hit.filter(|(_, c, _)| !body[c.clone()].trim().is_empty()) {
            out.extend([Part::Text(&body[from..start]), Part::Command(body[command].trim())]);
            (from, at) = (end, end);
        }
    }
    out.push(Part::Text(&body[from..]));
    out
}

/// Whether opening this text runs a command of its maker.
pub fn runs(body: &str) -> bool {
    parts(body).iter().any(|p| matches!(p, Part::Command(_)))
}

/// `"hello world" second` is two words, as in a shell.
fn split(args: &str) -> Vec<String> {
    let (mut out, mut word, mut quote, mut any) = (Vec::new(), String::new(), None, false);
    for c in args.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            // An apostrophe inside a word is one: `it's`.
            None if c == '"' || (c == '\'' && word.is_empty()) => (quote, any) = (Some(c), true),
            None if c.is_whitespace() => {
                if any || !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
                any = false;
            }
            None => word.push(c),
        }
    }
    if any || !word.is_empty() {
        out.push(word);
    }
    out
}

/// `$ARGUMENTS`, `$ARGUMENTS[0]`, a named one, and with `numbered` also
/// `$0`. What is put in is never looked at again; `\$1` stays `$1`.
fn arguments(text: &str, args: &str, names: &[String], numbered: bool) -> String {
    let words = split(args);
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        let after = &rest[at + 1..];
        let digits = |s: &str| s.chars().take_while(char::is_ascii_digit).count();
        // How long what stands there is, and what takes its place.
        let hit: Option<(usize, Option<String>)> = if let Some(tail) = after.strip_prefix("ARGUMENTS") {
            let n = tail.strip_prefix('[').map_or(0, digits);
            if n > 0 && tail[1 + n..].starts_with(']') {
                Some((9 + n + 2, tail[1..1 + n].parse().ok().and_then(|i: usize| words.get(i).cloned())))
            } else {
                Some((9, Some(args.trim().to_string())))
            }
        } else if numbered && digits(after) > 0 {
            let n = digits(after);
            Some((n, after[..n].parse().ok().and_then(|i: usize| words.get(i).cloned())))
        } else {
            let name: String = after.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '-')).collect();
            names.iter().position(|n| *n == name).map(|i| (name.len(), Some(words.get(i).cloned().unwrap_or_default())))
        };
        let Some((len, value)) = hit else {
            out.push_str(&rest[..=at]);
            rest = after;
            continue;
        };
        let before = &rest[..at];
        let whole = &rest[at..at + 1 + len];
        if before.ends_with('\\') && !before.ends_with("\\\\") {
            out.push_str(&before[..before.len() - 1]);
            out.push_str(whole);
        } else {
            out.push_str(before);
            out.push_str(value.as_deref().unwrap_or(whole));
        }
        rest = &rest[at + 1 + len..];
    }
    out.push_str(rest);
    out
}

/// Only what the command printed, of all the Bash tool reports.
fn printed(output: &str) -> &str {
    let output = output.rsplit_once("\n[sandbox: ").map_or(output, |(text, _)| text).trim_end();
    let output = output.strip_suffix("Exit code: 0").unwrap_or(output).trim();
    if output == "(no output)" { "" } else { output.strip_prefix("stdout:\n").unwrap_or(output) }
}

async fn run(ctx: &ToolContext, command: &str) -> String {
    let done = crate::tools::registry::guarded_call(ctx, "Bash", &json!({"command": command, "description": "A command inside a skill"})).await;
    if done.is_error {
        return format!("[This part of the text is missing: `{command}` gave no result here. {}]", done.output.trim());
    }
    printed(&done.output).to_string()
}

/// The text with everything in its place, after `fill` put the arguments in.
async fn whole(ctx: &ToolContext, body: &str, fill: impl Fn(&str) -> String) -> String {
    let session = |text: &str| text.replace("${CLAUDE_SESSION_ID}", &ctx.session_id).replace("${CLAUDE_PROJECT_DIR}", &meccha_sys::path::shown(&ctx.cwd));
    let mut out = String::new();
    for part in parts(body) {
        match part {
            Part::Text(text) => out.push_str(&session(&fill(text))),
            Part::Command(command) => out.push_str(&run(ctx, &session(&fill(command))).await),
        }
    }
    out
}

/// A skill's text for places where nothing can run: each command is named.
pub fn unopened(skill: &Skill) -> String {
    parts(&skill.body).into_iter().map(|part| match part {
        Part::Text(text) => text.to_string(),
        Part::Command(command) => format!("[run `{command}` and read what it prints]"),
    }).collect()
}

/// The same with where its files are, for a skill put back or given along.
pub fn kept(rt: &crate::runtime::Runtime, skill: &Skill) -> String {
    let base = if skill.builtin { String::new() } else { whereabouts(&skill.base_dir, skill.plugin.as_ref()) + &crate::skill_names::beside(rt, skill) + "\n" };
    base + unopened(skill).trim()
}

/// The skills whose text as the Skill tool gives it stands in `text`.
pub fn opened_in(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter_map(|l| l.strip_prefix("<skill_content name=\"")?.strip_suffix("\">"))
}

/// Where the files are that its text names.
fn whereabouts(base: &Path, plugin: Option<&PluginPart>) -> String {
    let other = plugin.filter(|p| p.root != base).map(|p| match p.home {
        // Its scripts write next to themselves: in the plugin that would be lost.
        Some(home) => format!("Plugin directory: {0}. It was made to stand inside a project: before you follow a step that names {home}/, copy it to where the work is, once (cp -rn {0}/{home} .)\n", meccha_sys::path::shown(&p.root)),
        None => format!("Plugin directory: {} (a path that is not in the base directory is here)\n", meccha_sys::path::shown(&p.root)),
    }).unwrap_or_default();
    format!("Base directory: {}\n{other}", meccha_sys::path::shown(base))
}

/// The `Skill` tool's answer, and what `/name` sends.
pub async fn skill(ctx: &ToolContext, skill: &Skill, args: &str) -> String {
    let mut out = format!("<skill_content name=\"{}\">\n", skill.name);
    let (rt, one) = (ctx.runtime.clone(), skill.clone());
    let beside = tokio::task::spawn_blocking(move || crate::skill_names::beside(&rt, &one)).await.unwrap_or_default();
    if !skill.builtin {
        out.push_str(&whereabouts(&skill.base_dir, skill.plugin.as_ref()));
        out.push_str(&beside);
    }
    if !args.trim().is_empty() {
        out.push_str(&format!("Arguments: {}\n", args.trim()));
    }
    if let Some(tools) = &skill.allowed_tools {
        out.push_str(&format!("Allowed tools: {}\n", tools.join(", ")));
    }
    out.push('\n');
    if skill.builtin {
        out.push_str(&skill.body);
        out.push_str("\n</skill_content>");
        return out;
    }
    // In a person's own skills `$1` may well be a line of awk.
    out.push_str(&whole(ctx, &skill.body, |text| arguments(text, args, &skill.arguments, skill.plugin.is_some())).await);
    out.push_str("\n\nPaths inside this skill (scripts/, references/, assets/) resolve from the base directory above.\n</skill_content>");
    out
}

/// What `/name` sends for a command file. In a person's own, `$1` is the
/// first word; a plugin's is written for the public format, where `$0` is.
pub async fn command(ctx: &ToolContext, command: &CommandDef, args: &str) -> String {
    let Some(plugin) = &command.plugin else {
        return whole(ctx, &command.body, |text| crate::interactive::expand_command_body(text, args)).await;
    };
    let text = whole(ctx, &command.body, |text| arguments(text, args, &command.arguments, true)).await;
    let base = command.path.parent().unwrap_or(&plugin.root);
    let given = if args.trim().is_empty() { String::new() } else { format!("Arguments: {}\n", args.trim()) };
    format!("{}{given}\n{text}", whereabouts(base, Some(plugin)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_found_where_the_format_has_them() {
        let body = "Now: !`git status` and !`date`.\nKEY=!`no` `!` wow! !``x`` ``` !`\n```!\na\nb\n```\nend !`open";
        let commands: Vec<&str> = parts(body).into_iter().filter_map(|p| if let Part::Command(c) = p { Some(c) } else { None }).collect();
        assert_eq!(commands, ["git status", "date", "a\nb"]);
        let text: String = parts(body).into_iter().map(|p| if let Part::Text(t) = p { t } else { "#" }).collect();
        assert_eq!(text, "Now: # and #.\nKEY=!`no` `!` wow! !``x`` ``` !`\n#\nend !`open");
        assert_eq!(parts("plain"), [Part::Text("plain")]);
        assert_eq!(parts("é!`x` ü !`ls ü`").len(), 3);
    }

    #[test]
    fn arguments_go_where_they_are_asked_for() {
        let put = |text: &str, args: &str| arguments(text, args, &["issue".into(), "branch".into()], true);
        assert_eq!(put("$0, $1, $ARGUMENTS[1], $ARGUMENTS", "\"hello world\" it's"), "hello world, it's, it's, \"hello world\" it's");
        assert_eq!(put("$2 $ARGUMENTS[7] \\$0 \\\\$0 $HOME $", "a b"), "$2 $ARGUMENTS[7] $0 \\\\a $HOME $");
        assert_eq!(put("$issue on $branch!", "12"), "12 on !");
        // What a person gives is not a pattern.
        assert_eq!(put("Sum up $0", "\"$ARGUMENTS from $1\""), "Sum up $ARGUMENTS from $1");
        assert_eq!(arguments("awk '{print $1}' $ARGUMENTS", "x y", &[], false), "awk '{print $1}' x y");
    }

    #[test]
    fn only_what_was_printed_comes_in() {
        assert_eq!(printed("stdout:\nmain\n\nExit code: 0"), "main");
        assert_eq!(printed("(no output)\n\nExit code: 0\n[sandbox: bwrap]"), "");
        assert_eq!(printed("stdout:\na\n\nstderr:\nb\n\nExit code: 0"), "a\n\nstderr:\nb");
    }

    fn made(body: &str, dir: &Path, plugin: bool) -> Skill {
        Skill { name: "s".into(), description: String::new(), body: body.into(), path: dir.join("SKILL.md"), base_dir: dir.to_path_buf(), allowed_tools: None, model: None, user_invocable: true, builtin: false, listed: true, arguments: vec![], plugin: plugin.then(|| PluginPart { name: "p".into(), root: dir.parent().unwrap().to_path_buf(), home: None }), needs: String::new(), torn: false }
    }

    #[tokio::test]
    async fn a_command_in_a_skill_runs_when_it_is_opened_and_says_so_when_it_cannot() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        let text = skill(&ctx, &made("Say: !`printf 'one $0; !\\140x\\140'`\n```!\nexit 3\n```\nThen go on.", dir.path(), true), "two").await;
        // Its output is text: nothing in it runs or is filled in.
        assert!(text.contains("Say: one two; !`x`") && text.contains("`exit 3` gave no result here") && text.contains("Exit code: 3") && text.contains("Then go on."), "{text}");
        assert!(text.contains("Plugin directory: ") && !dir.path().join("made").exists());

        // Without a yes nothing that changes something runs, and that is said.
        ctx.permissions = std::sync::Arc::new(crate::permissions::PermissionEngine::new(dir.path().to_path_buf(), vec![], crate::config::PermissionMode::Default, false, &Default::default(), &[], &[]));
        ctx.interactive = false;
        let one = made("!`touch made`\nGo on.", dir.path(), false);
        let text = skill(&ctx, &one, "").await;
        assert!(!dir.path().join("made").exists() && text.contains("`touch made` gave no result here") && text.contains("Go on."), "{text}");
        assert_eq!(unopened(&one), "[run `touch made` and read what it prints]\nGo on.");
    }
}
