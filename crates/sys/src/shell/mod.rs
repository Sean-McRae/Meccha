//! The shell that runs commands.

#[cfg(unix)]
#[path = "unix.rs"]
mod imp;
#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

pub use imp::*;

/// Bash waits for a command on its ninth descriptor and does it.
const TAKES_ONE: &str = r#"IFS= read -r -d '' -u 9 m || exit 0; exec 9<&-; eval "unset m;$m""#;

/// The language a command has to be written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Bash,
    PowerShell,
}

/// A process that starts with `argv`.
pub fn command(argv: &[String]) -> std::process::Command {
    let mut command = std::process::Command::new(&argv[0]);
    command.args(&argv[1..]);
    command
}
