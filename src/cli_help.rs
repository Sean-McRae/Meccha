//! How the command line itself speaks on a terminal: the help screens,
//! argument errors, and the question asked when a command was misspelt.
//!
//! All of it is for people. Into a pipe or a file, help and errors are
//! clap's own text, unchanged, because scripts read that.

use crate::cli::Cli;
use crate::cli_out;
use crate::theme::{self, paint_bold, paint_hex, BRAND, MUTED, TEXT};
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::CommandFactory;
use std::ffi::OsString;
use std::io::IsTerminal;

/// The subcommands by what people come for. A test keeps every visible
/// command in exactly one group.
pub const GROUPS: &[(&str, &[&str])] = &[
    ("Sessions", &["sessions", "memory", "live", "init", "evolve"]),
    ("Missions", &["mission", "inbox", "answer", "approve", "deny", "daemon", "talk"]),
    ("Setup", &["config", "doctor", "trust", "mcp", "plugin", "agents", "skills", "update", "voice"]),
    ("Inspect", &["audit", "bench", "version"]),
];

const STARTS: &[(&str, &str)] = &[
    ("meccha", "Start a session here"),
    ("meccha \"fix the tests\"", "Start with a first prompt"),
    ("meccha -p \"list the TODOs\"", "Answer once and exit"),
    ("meccha -c", "Continue the last session"),
];

const COMMON: &[(&str, &str)] = &[
    ("-r, --resume [ID]", "Resume a session"),
    ("    --model ID", "Use another model"),
    ("    --permission-mode MODE", "default, acceptEdits, plan, dontAsk, bypassPermissions"),
    ("    --autonomy full", "work to the end without asking anything"),
];

/// Two aligned columns at the two-column margin; the second wraps under
/// itself.
fn columns(rows: &[(String, String)], first: &str, second: &str, width: usize, color: bool) -> String {
    let left = rows.iter().map(|(a, _)| theme::str_width(a)).max().unwrap_or(0) + 3;
    let room = width.saturating_sub(left + 3).max(16);
    let mut out = String::new();
    for (a, b) in rows {
        for (i, part) in theme::wrap_hint(b, room).iter().enumerate() {
            let lead = if i == 0 { a.as_str() } else { "" };
            let pad = " ".repeat(left - theme::str_width(lead));
            out.push_str(&format!("  {}{pad}{}\n", paint_hex(first, lead, color), paint_hex(second, part, color)));
        }
    }
    out
}

fn named(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter().map(|(a, b)| (cli_out::as_typed(a), b.to_string())).collect()
}

/// `mech -h` on a terminal: one screen.
fn short_help(width: usize, color: bool) -> String {
    let groups: Vec<(String, String)> = GROUPS.iter().map(|(name, commands)| (name.to_string(), commands.join(" · "))).collect();
    let mut out = format!(
        "  {}  {}\n\n",
        paint_bold(BRAND, "Meccha", color),
        paint_hex(MUTED, &format!("{} · an agent for your computer", crate::config::VERSION), color)
    );
    out.push_str(&columns(&named(STARTS), TEXT, MUTED, width, color));
    out.push('\n');
    out.push_str(&columns(&groups, MUTED, TEXT, width, color));
    out.push_str(&format!("\n  {}\n", paint_hex(MUTED, "Common options", color)));
    out.push_str(&columns(&named(COMMON), TEXT, MUTED, width, color));
    out.push('\n');
    out.push_str(&cli_out::next_step_at("`meccha <command> -h` · every option: `meccha --help`", 2, Some(width), color));
    out
}

/// The commands with what each does, grouped: the top of `mech --help`.
fn command_groups(cmd: &clap::Command, width: usize, color: bool) -> String {
    let left = GROUPS.iter().flat_map(|(_, names)| names.iter()).map(|n| n.len()).max().unwrap_or(0) + 2;
    let mut out = String::new();
    for (group, names) in GROUPS {
        out.push_str(&format!("{}\n", paint_bold(BRAND, group, color)));
        for name in *names {
            let about = cmd.find_subcommand(name).and_then(|c| c.get_about()).map(|a| a.to_string()).unwrap_or_default();
            for (i, part) in theme::wrap_plain(&about, width.saturating_sub(left + 3).max(16)).iter().enumerate() {
                let lead = if i == 0 { *name } else { "" };
                out.push_str(&format!("  {}{}{part}\n", paint_bold(TEXT, lead, color), " ".repeat(left - lead.len())));
            }
        }
        out.push('\n');
    }
    out
}

/// The command as it is parsed for a person: laid out for the margin, with
/// the subcommands of the full help in groups.
fn for_terminal(mut cmd: clap::Command, width: usize, color: bool) -> clap::Command {
    let groups = command_groups(&cmd, width, color);
    cmd = cmd.term_width(width.saturating_sub(3).clamp(30, 100));
    // The full help lists them itself, so clap's flat list is left out.
    let names: Vec<String> = cmd.get_subcommands().map(|c| c.get_name().to_string()).collect();
    for name in names {
        cmd = cmd.mut_subcommand(name, |c| c.hide(true));
    }
    cmd.help_template(format!("{{about-with-newline}}\n{{usage-heading}} {{usage}}\n\n{groups}{{all-args}}{{after-help}}"))
}

/// Two columns in, without trailing blanks, the program named as typed.
fn inset(text: &str) -> String {
    let text = cli_out::as_typed(text);
    text.trim_end().lines().map(|l| if l.trim().is_empty() { "\n".to_string() } else { format!("  {l}\n") }).collect()
}

/// Parse `args` (the program's name first). Help, a version or an argument
/// error is printed here and ends the process with clap's exit code.
fn parse_args(args: Vec<OsString>) -> (Cli, usize) {
    use clap::FromArgMatches;
    let plain = crate::cli::no_color_requested();
    let color = |tty: bool| theme::styling_enabled(plain, tty);
    let (out_tty, err_tty) = (std::io::stdout().is_terminal(), std::io::stderr().is_terminal());
    let width = theme::content_width();
    let parsed = crate::cli::command().try_get_matches_from(&args).and_then(|m| {
        let cli = Cli::from_arg_matches(&m)?;
        let at = m.indices_of("prompt").and_then(|mut i| i.next()).unwrap_or(0);
        Ok((cli, at))
    });
    let err = match parsed {
        Ok(parsed) => return parsed,
        Err(err) => err,
    };
    let to_stdout = !err.use_stderr();
    if !(if to_stdout { out_tty } else { err_tty }) {
        err.exit();
    }
    let color = color(true);
    let code = err.exit_code();
    let text = match err.kind() {
        ErrorKind::DisplayVersion => {
            cli_out::raw(&err.to_string());
            std::process::exit(code);
        }
        ErrorKind::DisplayHelp | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            if err.to_string().trim() == crate::cli::command().render_help().to_string().trim() {
                short_help(width, color)
            } else {
                // The same request again, laid out for a person.
                let again = for_terminal(crate::cli::command(), width, color).try_get_matches_from(&args).err().unwrap_or(err);
                let shown = again.render();
                inset(&if color { shown.ansi().to_string() } else { shown.to_string() })
            }
        }
        _ => {
            let (what, next) = explain(&err, &args);
            cli_out::error_text(&what, &[], next.as_deref(), width, color)
        }
    };
    if to_stdout {
        cli_out::put(&text);
    } else {
        cli_out::put_err(&text);
    }
    cli_out::close();
    std::process::exit(code);
}

fn values(err: &clap::Error, kind: ContextKind) -> Vec<String> {
    match err.get(kind) {
        Some(ContextValue::String(s)) => vec![s.clone()],
        Some(ContextValue::Strings(all)) => all.clone(),
        Some(ContextValue::StyledStr(s)) => vec![s.to_string()],
        Some(ContextValue::StyledStrs(all)) => all.iter().map(|s| s.to_string()).collect(),
        _ => Vec::new(),
    }
}

/// `sessions list` for a command line that got as far as `sessions list`.
fn command_path(args: &[OsString]) -> String {
    let root = Cli::command();
    let mut at = &root;
    let mut path = Vec::new();
    for word in args.iter().skip(1).filter_map(|a| a.to_str()) {
        if let Some(sub) = at.find_subcommand(word) {
            path.push(sub.get_name().to_string());
            at = sub;
        }
    }
    path.join(" ")
}

/// What is wrong with the arguments, and what to type instead.
fn explain(err: &clap::Error, args: &[OsString]) -> (String, Option<String>) {
    let path = command_path(args);
    let program = if path.is_empty() { "meccha".to_string() } else { format!("meccha {path}") };
    let see = format!("`{program} --help`");
    // `--name <NAME>` is the option, then what it takes.
    let arg = values(err, ContextKind::InvalidArg).first().cloned().unwrap_or_default();
    let option = arg.split([' ', '=']).next().unwrap_or("").to_string();
    let value = values(err, ContextKind::InvalidValue).first().cloned().unwrap_or_default();
    let instead = |found: Vec<String>, prefix: &str| {
        let found: Vec<String> = found.iter().map(|f| format!("`{prefix}{f}`")).collect();
        (!found.is_empty()).then(|| format!("{} · or see {see}", found.join(" or ")))
    };
    // Clap also offers options that merely share some letters.
    let near = |found: Vec<String>| -> Vec<String> {
        let bare = |name: &str| name.split([' ', '=']).next().unwrap_or("").trim_start_matches('-').to_string();
        let typed = bare(&option);
        found.into_iter().filter(|f| bare(f).starts_with(&typed) && typed.len() > 2 || typing_distance(&bare(f), &typed) * 3 <= bare(f).len()).collect()
    };
    match err.kind() {
        ErrorKind::UnknownArgument => {
            let what = if arg.starts_with('-') { format!("Unknown option {arg}") } else { format!("Unexpected argument {arg}") };
            let first = args.iter().skip(1).filter_map(|a| a.to_str()).find(|a| !a.starts_with('-'));
            let misspelt = first.filter(|_| path.is_empty()).and_then(near_command);
            let next = match misspelt {
                Some(command) => Some(format!("Did you mean `meccha {command}`?")),
                None => instead(near(values(err, ContextKind::SuggestedArg)), "").or_else(|| Some(format!("See {see}"))),
            };
            (what, next)
        }
        ErrorKind::InvalidSubcommand => {
            let name = values(err, ContextKind::InvalidSubcommand).first().cloned().unwrap_or_default();
            let next = instead(values(err, ContextKind::SuggestedSubcommand), &format!("{program} ")).unwrap_or_else(|| format!("See {see}"));
            (format!("Unknown command {name}"), Some(next))
        }
        ErrorKind::InvalidValue if value.is_empty() => (format!("{option} needs a value"), choices(err).or(Some(format!("See {see}")))),
        ErrorKind::InvalidValue => {
            let next = instead(values(err, ContextKind::SuggestedValue), &format!("{option} ")).or_else(|| choices(err)).unwrap_or_else(|| format!("See {see}"));
            (format!("{option} does not take {value}"), Some(next))
        }
        ErrorKind::ValueValidation => {
            let why = std::error::Error::source(err).map(|s| s.to_string()).unwrap_or_default();
            let why = if why.is_empty() { String::new() } else { format!(": {why}") };
            (format!("{option} does not take {value}{why}"), Some(format!("See {see}")))
        }
        ErrorKind::MissingRequiredArgument => {
            let missing = values(err, ContextKind::InvalidArg);
            (format!("Missing {}", missing.join(", ")), Some(format!("See {see}")))
        }
        ErrorKind::ArgumentConflict => {
            let others = values(err, ContextKind::PriorArg);
            let what = if others.is_empty() || others.iter().all(|o| *o == arg) { format!("{option} was given more than once") } else { format!("{option} cannot be used with {}", others.join(", ")) };
            (what, Some(format!("See {see}")))
        }
        _ => {
            let text = err.to_string();
            let what = text.lines().next().unwrap_or("").trim_start_matches("error: ").to_string();
            (what, Some(format!("See {see}")))
        }
    }
}

fn choices(err: &clap::Error) -> Option<String> {
    let valid = values(err, ContextKind::ValidValue);
    (!valid.is_empty()).then(|| format!("One of {}", valid.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(", ")))
}

// ── A misspelt command ───────────────────────────────────────────────────

/// Edits between two words, where swapping two neighbours is one edit (the
/// commonest slip at a keyboard).
pub fn typing_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let differs = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + differs);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// The command `word` is a slip away from: one edit, two for a long name.
/// Very short names are close to too many ordinary words to guess at.
pub fn near_command(word: &str) -> Option<&'static str> {
    let word = word.to_ascii_lowercase();
    GROUPS
        .iter()
        .flat_map(|(_, names)| names.iter().copied())
        .filter(|name| name.len() >= 4)
        .map(|name| (typing_distance(&word, name), name))
        .filter(|(edits, name)| (1..=if name.len() >= 8 { 2 } else { 1 }).contains(edits))
        .min()
        .map(|(_, name)| name)
}

/// The command a prompt was probably meant to be: only when the prompt is
/// one or two bare words, as a command would be typed. Anything longer, or
/// quoted as one text, is a prompt.
fn meant_command(prompt: &[String]) -> Option<&'static str> {
    let bare = |w: &String| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !(1..=2).contains(&prompt.len()) || !prompt.iter().all(bare) {
        return None;
    }
    near_command(&prompt[0])
}

/// Parse the process's arguments. A misspelt command is pointed out before
/// it is sent to the model as a prompt: a session's terminal offers the
/// command, anything else gets a note and goes on.
pub fn parse() -> Cli {
    let args: Vec<OsString> = std::env::args_os().collect();
    let (cli, at) = parse_args(args.clone());
    let Some(command) = meant_command(&cli.prompt).filter(|_| cli.command.is_none()) else { return cli };
    let typed = cli.prompt.join(" ");
    let mut meant = cli.prompt.clone();
    meant[0] = command.to_string();
    let meant = meant.join(" ");
    if !crate::app::runs_interactive(&cli) {
        cli_out::warn(&format!("Sending “{typed}” as a prompt · for the command, run `meccha {meant}`"));
        return cli;
    }
    match ask(&typed, &meant, cli_out::stdout_color(cli.no_color)) {
        Some(true) => {
            let mut args = args;
            // clap counts bundled flags one by one, so its index is checked.
            let is_word = |i: &usize| args.get(*i).is_some_and(|a| *a == *cli.prompt[0]);
            if let Some(i) = Some(at).filter(is_word).or_else(|| (1..args.len()).find(is_word)) {
                args[i] = command.into();
            }
            parse_args(args).0
        }
        Some(false) => cli,
        None => std::process::exit(130),
    }
}

/// Run the command (true), send the prompt (false), or neither.
fn ask(typed: &str, meant: &str, color: bool) -> Option<bool> {
    use crate::select::{Choice, Dialog, SelectOutcome, SelectSpec};
    let Some(mut dialog) = Dialog::open(color) else { return Some(false) };
    let run = cli_out::as_typed(&format!("meccha {meant}"));
    let choices = vec![
        Choice::new(format!("Run {run}")),
        Choice::new(format!("Send “{typed}” as a prompt")),
    ];
    let mut spec = SelectSpec::new(choices, color);
    spec.title = Some("Did you mean a command?".to_string());
    spec.type_to_edit = false;
    spec.hints = vec![("↑↓", "to navigate"), ("enter", "to select"), ("esc", "to quit")];
    match dialog.select(&spec) {
        SelectOutcome::Chosen { index: 0, .. } => Some(true),
        SelectOutcome::Chosen { .. } => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<OsString> {
        line.split(' ').map(OsString::from).collect()
    }

    fn told(line: &str) -> (String, Option<String>) {
        let args = args(line);
        let err = crate::cli::command().try_get_matches_from(&args).unwrap_err();
        explain(&err, &args)
    }

    #[test]
    fn every_command_is_in_exactly_one_group() {
        let mut grouped: Vec<&str> = GROUPS.iter().flat_map(|(_, names)| names.iter().copied()).collect();
        grouped.sort_unstable();
        let cmd = Cli::command();
        let mut all: Vec<&str> = cmd.get_subcommands().filter(|c| !c.is_hide_set()).map(|c| c.get_name()).collect();
        all.sort_unstable();
        assert_eq!(grouped, all);
        let help = short_help(100, false);
        assert!(help.lines().count() <= 28, "one screen: {help}");
        assert!(short_help(60, false).lines().all(|l| theme::str_width(l) < 60));
        assert!(!help.contains('`'), "{help}");
    }

    #[test]
    fn argument_errors_say_what_is_wrong_and_what_to_type() {
        let (what, next) = told("meccha --outptu-format json");
        assert_eq!(what, "Unknown option --outptu-format");
        assert!(next.unwrap().starts_with("`--output-format` · or see `meccha --help`"));
        let (what, next) = told("meccha sessions lst");
        assert_eq!(what, "Unknown command lst");
        assert!(next.unwrap().contains("`meccha sessions list`"));
        let (what, _) = told("meccha --permission-mode nope");
        assert!(what.starts_with("--permission-mode does not take nope"), "{what}");
        let (what, next) = told("meccha answer Q3");
        assert!(what.contains("QUESTION ANSWER"), "{what}");
        assert_eq!(next.unwrap(), "See `meccha answer --help`");
        let (_, next) = told("meccha doctr --full");
        assert_eq!(next.unwrap(), "Did you mean `meccha doctor`?");
    }

    #[test]
    fn only_a_slip_in_one_or_two_bare_words_is_taken_for_a_command() {
        let meant = |words: &[&str]| meant_command(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        assert_eq!(meant(&["doctr"]), Some("doctor"));
        assert_eq!(meant(&["sesions", "list"]), Some("sessions"));
        assert_eq!(meant(&["dameon", "status"]), Some("daemon"));
        for prompt in [&["fix", "tests"][..], &["hello"], &["sesions list"], &["doctr", "is", "broken"], &["doctr."], &["explain"], &["map"], &["docs"], &["review"]] {
            assert_eq!(meant(prompt), None, "{prompt:?}");
        }
    }
}
