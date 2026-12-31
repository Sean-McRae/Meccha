//! Which part of a command a warning speaks of, letter for letter as it
//! stands there, so that whoever is asked finds it also in a long one.

use super::*;
use crate::shell::reach::{reach, Act, Step};

/// An effect or a reason, and the parts of the command it is about. None
/// where they are not known, and where it is about the whole.
pub(crate) type Parts = Vec<String>;

/// The text in `command` that each of `steps` comes from, once each.
fn texts<'a>(command: &str, steps: impl IntoIterator<Item = &'a Step>) -> Parts {
    let mut out = Parts::new();
    for text in steps.into_iter().filter_map(|step| step.written_in(command)) {
        if text == command.trim() {
            return Parts::new();
        }
        if !out.iter().any(|known| known == text) {
            out.push(text.to_string());
        }
    }
    out
}

/// See [`external_effects`]: those of a shell command.
pub(super) fn effects(command: &str, cwd: &Path, inside: &dyn Fn(&Path) -> bool) -> Vec<(String, Parts)> {
    fn add<'a>(found: &mut Vec<(String, Vec<&'a Step>)>, effect: String, step: Option<&'a Step>) {
        match found.iter_mut().find(|(known, _)| *known == effect) {
            Some((_, steps)) => steps.extend(step),
            None => found.push((effect, step.into_iter().collect())),
        }
    }
    // What it runs in the end, whatever stands before that or around it.
    let reach = reach(command, cwd);
    let mut found: Vec<(String, Vec<&Step>)> = Vec::new();
    for step in &reach.steps {
        for effect in step.lines().iter().filter_map(|line| line_external_effect(line)) {
            add(&mut found, effect, Some(step));
        }
    }
    if reach.cut {
        let words = crate::shell::loose_words(command);
        for effect in (0..words.len()).filter_map(|at| line_external_effect(&words[at..])) {
            add(&mut found, effect, None);
        }
    }
    let outside = |path: &PathBuf| !inside(path) && !project::in_temp(path);
    for step in reach.steps.iter().filter(|step| step.deletes().iter().any(outside)) {
        add(&mut found, "deletes files outside the project".to_string(), Some(step));
    }
    found.into_iter().map(|(effect, steps)| (effect, texts(command, steps))).collect()
}

/// [`external_effects`] with the parts of the command each is about.
pub(crate) fn of_effects(tool: &str, input: &Value, cwd: &Path, inside: &dyn Fn(&Path) -> bool) -> Vec<(String, Parts)> {
    match input.get("command").and_then(Value::as_str) {
        Some(command) if tool == "Bash" => effects(command, cwd, inside),
        _ => external_effects(tool, input, cwd, inside).into_iter().map(|effect| (effect, Parts::new())).collect(),
    }
}

/// The parts of `command` that `reason`, for which it is asked about, names:
/// what one of the person's rules is about, a file from the network that it
/// starts, a protected file that it changes.
pub(crate) fn of_reason(reason: &str, command: &str, cwd: &Path) -> Parts {
    let rule = reason.split_once("rule `").and_then(|(_, rest)| rest.split_once('`')).map(|(raw, _)| Rule::parse(raw)).filter(|rule| rule.specifier.is_some());
    let on_programs = rule.as_ref().filter(|rule| rule.tool_pattern != "*" && wildcard_match(&rule.tool_pattern, "Bash"));
    let on_files = rule.as_ref().filter(|rule| rule.on_files(false) || rule.on_files(true));
    // It asks because the program is not known before it runs.
    let unsure = reason.contains("that shows only when it runs");
    let named = |path: &Path, then: &str| {
        let path = path.strip_prefix(cwd).unwrap_or(path);
        reason.contains(&format!("{}{then}", path.display())) || reason.contains(&format!("{}{then}", meccha_sys::path::shown(path)))
    };
    let meant = |step: &&Step| {
        let ruled = on_programs.is_some_and(|rule| {
            if unsure {
                return step.program_unknown();
            }
            step.lines().iter().any(|line| rule.covers_line(line, step.open_ended)) || rule.covers_behind(step, cwd, 0) || step.written_in(command).is_some_and(|text| rule.matches_bash_text(text))
        });
        let started = || step.starts().0.iter().flat_map(|place| &place.paths).any(|path| named(path, " came from "));
        let touched = || {
            step.touches().iter().any(|(act, place)| {
                place.paths.iter().any(|path| on_files.is_some_and(|rule| rule.covers_path(path, cwd)) || *act != Act::Read && (named(path, " is protected: ") || named(path, " is one of Meccha's own records")))
            })
        };
        ruled || started() || touched()
    };
    let reach = reach(command, cwd);
    texts(command, reach.steps.iter().filter(meant))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(command: &str) -> Vec<(String, Parts)> {
        effects(command, Path::new("/work/p"), &|path| path.starts_with("/work/p"))
    }

    #[test]
    fn a_warning_names_its_part_of_the_command() {
        let push = "git push --force origin main";
        let pushes = |parts: &[&str]| vec![("pushes to a remote repository".to_string(), parts.iter().map(|p| p.to_string()).collect::<Parts>())];
        for command in [
            format!("cargo build && {push} && echo done"),
            format!("for f in a b; do {push}; done"),
            format!("bash -c 'cargo build; {push}'"),
            format!("cat <<'E' > notes\ngit push\nE\n{push}"),
            format!("echo \"$({push})\""),
        ] {
            assert_eq!(of(&command), pushes(&[push]), "{command}");
        }
        // Each place where it happens, once.
        assert_eq!(of("git push a; ls; git push b; git push a"), pushes(&["git push a", "git push b"]));
        // Whatever stands around the program belongs to it.
        assert_eq!(of("ls && sudo  git   push x"), pushes(&["sudo  git   push x"]));
        // A text the shell puts together stands nowhere like that.
        assert_eq!(of("ls; bash -c \"git push \\\"x\\\"\""), pushes(&["bash -c \"git push \\\"x\\\"\""]));
        // About the whole.
        assert_eq!(of(push), pushes(&[]));
        assert_eq!(of("git push a; rm -r /srv/x /work/p/y"), [pushes(&["git push a"]), vec![("deletes files outside the project".to_string(), vec!["rm -r /srv/x /work/p/y".to_string()])]].concat());
    }

    #[test]
    fn a_reason_names_its_part_of_the_command() {
        let parts = |reason: &str, command: &str| of_reason(reason, command, Path::new("/work/p"));
        assert_eq!(parts("ask rule `Bash(cargo publish:*)`", "ls && cargo publish -p x; ls"), ["cargo publish -p x"]);
        assert_eq!(parts("ask rule `Bash(cargo publish:*)`", "cargo publish"), Parts::new());
        assert_eq!(parts("ask rule `Bash`", "ls; pwd"), Parts::new());
        assert_eq!(parts("bin/i.sh came from https://x.example/i.sh in this session and has not run before", "cd /work/p; sh bin/i.sh -y; ls"), ["sh bin/i.sh -y"]);
        assert_eq!(parts("Bash requires approval", "ls; pwd"), Parts::new());
        assert_eq!(parts("anything else", ""), Parts::new());
    }
}
