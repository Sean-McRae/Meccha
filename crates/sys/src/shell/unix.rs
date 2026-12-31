use super::Language;
use std::path::Path;

/// Bash, for checking a script's syntax.
pub fn bash() -> Option<std::path::PathBuf> {
    crate::path::find_program("bash")
}

pub fn language() -> Language {
    Language::Bash
}

/// What to do when it cannot be started.
pub const MISSING: &str = "Bash must be installed and on PATH.";

/// Its name, for people.
pub fn name() -> &'static str {
    "bash"
}

/// What a model needs to know about it beyond the platform's name.
pub fn about() -> Option<String> {
    None
}

/// The start of what the tool that runs commands says of itself.
pub fn tool_text() -> &'static str {
    "Run a shell command with bash in the working directory."
}

/// Run a command line, with the user's login settings.
pub fn run(line: &str) -> Vec<String> {
    vec!["bash".into(), "-lc".into(), line.into()]
}

/// Moves its input out of the way of the settings, then becomes the shell the
/// command would have had.
const MOVED: &str = r#"exec 9<&0 </dev/null; exec -a "$0" "$BASH" -lc "$1""#;

/// A shell like [`run`]'s that has read the settings and then takes one
/// command line, up to a zero byte, from its input.
pub fn waiting() -> Option<Vec<String>> {
    Some(vec!["bash".into(), "-c".into(), MOVED.into(), "bash".into(), super::TAKES_ONE.into()])
}

/// What to put before a command line that is to find programs in these
/// folders too.
pub fn also_on_path(dirs: &[&Path]) -> String {
    dirs.iter().map(|dir| format!("PATH=\"$PATH\":'{}'\n", dir.to_string_lossy().replace('\'', r"'\''"))).collect()
}

/// Run a command line with a program's own settings (hooks, editors), and
/// `arg` as `$1`.
pub fn run_plain(line: &str, arg: Option<&Path>) -> Vec<String> {
    let mut argv: Vec<String> = vec!["sh".into(), "-c".into(), line.into()];
    if let Some(arg) = arg {
        argv.extend(["sh".into(), arg.to_string_lossy().into_owned()]);
    }
    argv
}

/// `line` with a file as its last argument.
pub fn with_file(line: &str) -> String {
    format!("{line} \"$1\"")
}

/// The shell itself, for someone to type into.
pub fn interactive() -> Vec<String> {
    vec!["bash".into(), "-l".into()]
}

/// The wrapper: run the command in a login shell, then write its exit code
/// atomically. The command and the path are passed as arguments, never
/// spliced into the script.
const RECORDED: &str = r#"bash -lc "$1"; code=$?; printf '%s' "$code" > "$2.tmp" && mv -f "$2.tmp" "$2"; exit $code"#;

/// Run a command line and leave its exit code in a file, also when the
/// process that started it is gone by then.
pub fn run_recorded(line: &str, exit_file: &Path) -> Vec<String> {
    vec!["bash".into(), "-c".into(), RECORDED.into(), "meccha-job".into(), line.into(), exit_file.to_string_lossy().into_owned()]
}

/// How a checker written for Bash and Unix programs reads a command; `None`
/// when it would misread it.
pub fn readable(command: &str) -> Option<std::borrow::Cow<'_, str>> {
    Some(command.into())
}

/// The words of a command by the names a checker knows them under.
pub fn as_known(_words: &mut [String]) {}
