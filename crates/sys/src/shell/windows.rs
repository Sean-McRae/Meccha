//! Git Bash when it is installed, else PowerShell. A bare `bash` is never
//! used: Windows' own `bash.exe` is a Linux in a virtual machine (WSL), with
//! other files and other programs.

use super::Language;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

struct Shell {
    language: Language,
    program: PathBuf,
    name: &'static str,
}

/// Windows takes command lines up to 32,767 characters; a longer script
/// goes through a file.
const LONGEST_LINE: usize = 30_000;

fn shell() -> &'static Shell {
    static SHELL: OnceLock<Shell> = OnceLock::new();
    SHELL.get_or_init(|| {
        let chosen = std::env::var_os("MECCHA_SHELL").map(PathBuf::from).filter(|p| p.is_file());
        chosen.or_else(git_bash).map(known).unwrap_or_else(powershell)
    })
}

fn known(program: PathBuf) -> Shell {
    match program.file_stem().unwrap_or_default().to_string_lossy().to_ascii_lowercase().as_str() {
        "powershell" => Shell { language: Language::PowerShell, program, name: "Windows PowerShell" },
        "pwsh" => Shell { language: Language::PowerShell, program, name: "PowerShell" },
        _ => Shell { language: Language::Bash, program, name: "Git Bash" },
    }
}

fn git_bash() -> Option<PathBuf> {
    let beside_git = crate::path::find_program("git").and_then(|git| Some(git.parent()?.parent()?.to_path_buf()));
    let folder = |var: &str, rest: &str| std::env::var_os(var).map(|base| PathBuf::from(base).join(rest));
    [
        crate::win::git_folder(),
        beside_git,
        folder("ProgramFiles", "Git"),
        folder("ProgramFiles(x86)", "Git"),
        folder("LOCALAPPDATA", r"Programs\Git"),
        folder("USERPROFILE", r"scoop\apps\git\current"),
    ]
    .into_iter()
    .flatten()
    .flat_map(|git| [git.join(r"bin\bash.exe"), git.join(r"usr\bin\bash.exe")])
    .find(|bash| bash.is_file())
}

fn powershell() -> Shell {
    if let Some(program) = crate::path::find_program("pwsh") {
        return known(program);
    }
    let system = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    known(system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
}

/// Bash, for checking a script's syntax.
pub fn bash() -> Option<PathBuf> {
    match shell().language {
        Language::Bash => Some(shell().program.clone()),
        Language::PowerShell => None,
    }
}

pub fn language() -> Language {
    shell().language
}

/// What to do when it cannot be started.
pub const MISSING: &str = "Install Git for Windows, or set MECCHA_SHELL to the full path of a shell.";

/// Its name, for people.
pub fn name() -> &'static str {
    shell().name
}

/// What a model needs to know about it beyond the platform's name.
pub fn about() -> Option<String> {
    Some(match shell().name {
        "Git Bash" => "Git Bash (paths as C:/a/b)".into(),
        "PowerShell" => "PowerShell 7, not bash".into(),
        _ => "PowerShell 5.1, not bash".into(),
    })
}

/// The start of what the tool that runs commands says of itself.
pub fn tool_text() -> &'static str {
    match shell().name {
        "Git Bash" => "Run a shell command with bash in the working directory.",
        "PowerShell" => "Execute a command with PowerShell 7 in the working directory: there is no bash here, so write PowerShell.",
        _ => "Execute a command with Windows PowerShell 5.1 in the working directory: there is no bash here, so write PowerShell (`;` and `if ($?)`, as it has no `&&` or `||`).",
    }
}

/// The user has settings for login shells. Without them a login shell only
/// costs time (over a second): a Windows program already has the whole PATH.
fn has_login_settings() -> bool {
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from) else { return false };
    [".bash_profile", ".bash_login", ".profile"].iter().any(|name| home.join(name).is_file())
}

/// Run a command line, with the user's login settings.
pub fn run(line: &str) -> Vec<String> {
    start(line, has_login_settings(), &[])
}

/// A shell like [`run`]'s that has read the settings and then takes one
/// command line, up to a zero byte, from its input.
pub fn waiting() -> Option<Vec<String>> {
    if language() != Language::Bash {
        return None;
    }
    // Its input is moved out of the way of the settings first.
    Some(if has_login_settings() {
        start(r#"exec 9<&0 </dev/null; exec -a "$0" "$BASH" -lc "$1""#, false, &["/usr/bin/bash".into(), super::TAKES_ONE.into()])
    } else {
        start(&format!("exec 9<&0 </dev/null; {}", super::TAKES_ONE), false, &[])
    })
}

/// What to put before a command line that is to find programs in these
/// folders too.
pub fn also_on_path(dirs: &[&Path]) -> String {
    let one = |dir: &&Path| match language() {
        // There `:` stands between two folders, so a drive is `/c`.
        Language::Bash => {
            let dir = crate::path::shown(dir);
            let dir = match dir.split_once(":/") {
                Some((drive, rest)) if drive.len() == 1 => format!("/{}/{rest}", drive.to_ascii_lowercase()),
                _ => dir,
            };
            format!("PATH=\"$PATH\":'{}'\n", dir.replace('\'', r"'\''"))
        }
        Language::PowerShell => format!("$env:PATH += {}\n", quoted(&format!(";{}", dir.display()))),
    };
    dirs.iter().map(one).collect()
}

/// Run a command line with a program's own settings (hooks, editors), and
/// `arg` as `$1`.
pub fn run_plain(line: &str, arg: Option<&Path>) -> Vec<String> {
    match (language(), arg) {
        (Language::Bash, Some(arg)) => start(line, false, &["sh".into(), crate::path::shown(arg)]),
        (Language::PowerShell, Some(arg)) => start(&line.replace("\"$1\"", &quoted(&arg.to_string_lossy())), false, &[]),
        _ => start(line, false, &[]),
    }
}

/// `line` with a file as its last argument.
pub fn with_file(line: &str) -> String {
    match language() {
        // `C:\Program Files\…\editor.exe`, whole or already in quotes.
        Language::Bash if Path::new(line).is_file() => format!("'{}' \"$1\"", line.replace('\'', r"'\''")),
        Language::PowerShell if Path::new(line).is_file() => format!("& {} \"$1\"", quoted(line)),
        Language::PowerShell if line.starts_with(['"', '\'']) => format!("& {line} \"$1\""),
        _ => format!("{line} \"$1\""),
    }
}

/// The shell itself, for someone to type into.
pub fn interactive() -> Vec<String> {
    let program = shell().program.to_string_lossy().into_owned();
    match language() {
        Language::Bash => vec![program, "-l".into(), "-i".into()],
        Language::PowerShell => vec![program, "-NoLogo".into()],
    }
}

/// Run a command line and leave its exit code in a file, also when the
/// process that started it is gone by then.
pub fn run_recorded(line: &str, exit_file: &Path) -> Vec<String> {
    match language() {
        Language::Bash => {
            const RECORDED: &str = r#"(eval "$1"); code=$?; printf '%s' "$code" > "$2.tmp" && mv -f "$2.tmp" "$2"; exit $code"#;
            start(RECORDED, has_login_settings(), &["meccha-job".into(), line.into(), crate::path::shown(exit_file)])
        }
        Language::PowerShell => {
            // Its own process, so that the command's `exit` ends only that.
            let mut inner = run(line);
            let program = inner.remove(0);
            let args = inner.iter().map(|arg| quoted(arg)).collect::<Vec<_>>().join(",");
            // Started this way because PowerShell 5 drops quotes inside
            // arguments it passes on.
            let file = quoted(&exit_file.to_string_lossy());
            let script = format!(
                "$p = [Diagnostics.ProcessStartInfo]::new({}); $p.UseShellExecute = $false; \
                 $p.Arguments = (@({args}) | ForEach-Object {{ '\"' + ($_ -replace '(\\\\*)\"', '$1$1\\\"' -replace '(\\\\+)$', '$1$1') + '\"' }}) -join ' '; \
                 $r = [Diagnostics.Process]::Start($p); $r.WaitForExit(); $code = $r.ExitCode; \
                 [IO.File]::WriteAllText({file} + '.tmp', \"$code\"); Move-Item -Force -LiteralPath ({file} + '.tmp') -Destination {file}; exit $code",
                quoted(&program)
            );
            powershell_line(&script)
        }
    }
}

/// Text as a PowerShell string.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn start(line: &str, login: bool, args: &[String]) -> Vec<String> {
    let program = shell().program.to_string_lossy().into_owned();
    if language() == Language::PowerShell {
        // The command's own exit code, and text as UTF-8, also in files (5.1
        // writes `>` as UTF-16).
        let script = format!(
            "$OutputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); $ProgressPreference = 'SilentlyContinue'; \
             $PSDefaultParameterValues['Out-File:Encoding'] = $PSDefaultParameterValues['*-Content:Encoding'] = 'utf8'\n{line}\n\
             if (-not $?) {{ if ($LASTEXITCODE) {{ exit $LASTEXITCODE }}; exit 1 }}"
        );
        return powershell_line(&script);
    }
    let mut argv = vec![program, if login { "-lc" } else { "-c" }.to_string()];
    let long = line.len() + args.iter().map(String::len).sum::<usize>() > LONGEST_LINE;
    let as_it_is = |mut argv: Vec<String>| {
        let Some((name, rest)) = args.split_first() else {
            argv.push(for_msys(line));
            return argv;
        };
        // The space that keeps an argument from being expanded comes off
        // again before the command sees it.
        let line = if rest.is_empty() { line.into() } else { format!("set -- \"${{@# }}\"; {line}") };
        argv.extend([for_msys(&line), name.clone()]);
        argv.extend(rest.iter().map(|arg| for_msys(&format!(" {arg}"))));
        argv
    };
    if !long {
        return as_it_is(argv);
    }
    // Every text through its own file, gone as soon as it is read.
    let mut script = String::from("set --");
    let mut files = Vec::new();
    let name = args.first().cloned().unwrap_or_else(|| "bash".into());
    for text in std::iter::once(line).chain(args.iter().skip(1).map(String::as_str)) {
        let Some(file) = script_file(text, "sh") else {
            return as_it_is(argv);
        };
        // `x` keeps the newlines at the end.
        script.insert_str(0, &format!("m{}=$(cat '{}'; echo x); ", files.len(), crate::path::shown(&file)));
        script.push_str(&format!(" \"${{m{}%x}}\"", files.len()));
        files.push(format!("'{}'", crate::path::shown(&file)));
    }
    // `echo` ends its line, which `$(…)` drops again.
    script.push_str(&format!("; rm -f {}; m0=$1; shift; eval \"$m0\"", files.join(" ")));
    argv.push(for_msys(&script));
    argv.push(name);
    argv
}

fn powershell_line(script: &str) -> Vec<String> {
    let mut argv: Vec<String> = [&*shell().program.to_string_lossy(), "-NoProfile", "-NonInteractive", "-Command"].map(String::from).to_vec();
    let file = (script.len() > LONGEST_LINE).then(|| script_file(script, "txt")).flatten();
    argv.push(match file {
        Some(file) => {
            let file = quoted(&file.to_string_lossy());
            format!("$m = [IO.File]::ReadAllText({file}); Remove-Item -LiteralPath {file}; Invoke-Expression $m")
        }
        None => script.into(),
    });
    argv
}

fn script_file(text: &str, ending: &str) -> Option<PathBuf> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!("meccha-command-{}-{}.{ending}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_file(&path);
    let mut options = std::fs::OpenOptions::new();
    crate::fs::private(options.write(true).create_new(true)).open(&path).ok()?.write_all(text.as_bytes()).ok()?;
    Some(path)
}

/// An argument that reaches a Git Bash program as it is. Rust writes
/// arguments the way most Windows programs read them; these read `\\` as
/// one backslash everywhere, not only before a quote, and expand `*` in an
/// argument without quotes (Rust quotes what has a space).
fn for_msys(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    if !text.contains([' ', '\t']) {
        out.push(' ');
    }
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let after = rest[at..].trim_start_matches('\\');
        let run = rest.len() - at - after.len();
        // Before a quote or at the end Rust doubles them itself.
        let times = if after.is_empty() || after.starts_with('"') { run } else { 2 * run };
        out.extend(std::iter::repeat_n('\\', times));
        rest = after;
    }
    out.push_str(rest);
    out
}

/// How a checker written for Bash and Unix programs reads a command; `None`
/// when it would misread it. Of PowerShell that is all but the plainest: one
/// command, its words, and quotes without anything to work out in them.
pub fn readable(command: &str) -> Option<std::borrow::Cow<'_, str>> {
    if language() == Language::Bash {
        return Some(command.into());
    }
    let command = command.trim_end();
    let plain = |c: char| c.is_alphanumeric() || " _-./\\:=+~*?\"'".contains(c);
    // A backslash is a letter of a path here, not an escape.
    command.chars().all(plain).then(|| command.replace('\\', "/").into())
}

/// The words of a command by the names a checker knows them under: Windows
/// finds `RM.EXE` where `rm` is meant, and PowerShell has names of its own.
pub fn as_known(words: &mut [String]) {
    for word in words.iter_mut() {
        let end = word.to_ascii_lowercase();
        if let Some(stem) = [".exe", ".cmd", ".bat", ".com"].iter().find_map(|ending| end.strip_suffix(ending)).filter(|stem| !stem.is_empty() && !stem.ends_with('/')) {
            word.truncate(stem.len());
        }
    }
    for word in words.iter_mut() {
        if word.starts_with('-') || word.contains('=') {
            continue;
        }
        let name = word.to_ascii_lowercase();
        *word = match name.as_str() {
            "remove-item" | "ri" | "del" | "erase" | "rd" if language() == Language::PowerShell => "rm".into(),
            _ if word.contains('/') => word.clone(),
            _ => name,
        };
        // What these run is a program again.
        if !matches!(word.as_str(), "env" | "xargs" | "exec" | "command" | "nohup" | "setsid" | "builtin" | "sudo" | "time" | "nice" | "timeout" | "winpty") {
            break;
        }
    }
    if language() == Language::PowerShell && words.first().is_some_and(|w| w == "rm") {
        for word in &mut words[1..] {
            // Every start of `-Recurse` means it.
            let flag = word.to_ascii_lowercase();
            if flag.len() > 1 && "-recurse".starts_with(&flag) {
                *word = "-r".into();
            }
        }
    }
}
