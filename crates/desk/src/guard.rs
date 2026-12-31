//! What stays the person's: passwords, the system's own security questions,
//! and Meccha's permission dialogs.

use crate::Window;

/// Programs whose windows hold secrets.
const VAULTS: &[&str] = &[
    "1password", "bitwarden", "keepass", "keepassxc", "lastpass", "dashlane", "enpass", "nordpass", "proton pass", "protonpass", "roboform", "keeper password", "keeperpasswordmanager", "keychain access", "passwords",
    "seahorse", "kwalletmanager", "kwalletmanager5", "authy", "authenticator",
];

/// Programs in which the system asks the person itself.
const ASKERS: &[&str] = &[
    "consent", "credentialuibroker", "logonui", "lockapp", "windows security", "securityagent", "securityhealthsystray", "coreauthd", "coreautha", "loginwindow", "universalaccessauthwarn", "polkit-gnome-authentication-agent-1", "polkit-kde-authentication-agent-1", "polkit",
    "pinentry", "pinentry-gtk-2", "pinentry-gnome3", "pinentry-qt", "gcr-prompter", "gnome-keyring-daemon", "ssh-askpass", "ksshaskpass", "kwalletd5", "kwalletd6", "lxqt-policykit-agent",
];

/// Programs a command can be typed into.
const SHELLS: &[&str] = &[
    "windowsterminal", "windows terminal", "terminal", "cmd", "powershell", "pwsh", "conhost", "openconsole", "wt", "alacritty", "kitty", "wezterm", "wezterm-gui", "iterm2", "ghostty", "warp", "hyper", "tabby", "mintty", "xterm", "uxterm", "gnome-terminal", "gnome-terminal-server",
    "konsole", "xfce4-terminal", "tilix", "foot", "urxvt", "st", "ptyxis", "kgx", "run",
];

/// Programs in which what is chosen is files.
const FILES: &[&str] = &["explorer", "windows explorer", "file explorer", "finder", "files", "nautilus", "org.gnome.nautilus", "dolphin", "thunar", "nemo", "caja", "pcmanfm", "pcmanfm-qt", "totalcmd", "totalcmd64", "total commander", "doublecmd", "double commander", "forklift", "path finder"];

fn is(w: &Window, names: &[&str]) -> bool {
    let (program, file) = (w.program.to_lowercase(), w.file.to_lowercase());
    names.iter().any(|n| file == *n || program == *n || n.len() > 6 && program.starts_with(n))
}

/// Why nobody but the person works in this window, if so.
pub fn persons(w: &Window) -> Option<String> {
    if is(w, ASKERS) {
        return Some(format!("{} is where the system asks the person themselves: only they answer it. Tell them what is asked and go on when they are done", named(w)));
    }
    if is(w, VAULTS) {
        return Some(format!("{} holds the person's passwords: Meccha does not read or work in it. Ask them to do this part", named(w)));
    }
    None
}

/// What the hands left to the person, where that is why they did not act.
pub fn is_the_persons(told: &str) -> Option<&'static str> {
    [
        ("only the person types there", "A password field"),
        ("is where the system asks the person themselves", "A question of the system"),
        ("holds the person's passwords", "Something in the password manager"),
    ]
    .into_iter()
    .find_map(|(says, what)| told.contains(says).then_some(what))
}

/// Whether what is typed here runs as a command.
pub fn runs_commands(w: &Window) -> bool {
    is(w, SHELLS)
}

/// Whether the Delete key deletes files here.
pub fn holds_files(w: &Window) -> bool {
    is(w, FILES)
}

fn named(w: &Window) -> &str {
    if w.program.is_empty() { &w.title } else { &w.program }
}

/// Whether two names mean one program: "notepad" and "Notepad", "excel" and
/// "Microsoft Excel".
pub fn same_program(a: &str, b: &str) -> bool {
    let words = |s: &str| -> Vec<String> { s.to_lowercase().trim_end_matches(".exe").trim_end_matches(".app").split(|c: char| !c.is_alphanumeric() && c != '+').filter(|w| !w.is_empty()).map(str::to_string).collect() };
    let (a, b) = (words(a), words(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let size = |w: &[String]| (w.len(), w.iter().map(String::len).sum::<usize>());
    let (few, many) = if size(&a) <= size(&b) { (&a, &b) } else { (&b, &a) };
    // Whole words of the longer name, the last of them possibly begun only.
    few == many || few.concat() == many.concat() || few.iter().map(String::len).sum::<usize>() >= 3 && many.windows(few.len()).any(|w| w == few.as_slice()) || few.len() == 1 && few[0].len() >= 4 && many[0].starts_with(few[0].as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(program: &str, file: &str) -> Window {
        Window { program: program.into(), file: file.into(), ..Window::default() }
    }

    #[test]
    fn secrets_and_security_questions_are_the_persons() {
        assert!(persons(&window("Consent UI for administrative applications", "consent")).unwrap().contains("the system asks"));
        assert!(persons(&window("1Password", "1Password")).unwrap().contains("passwords"));
        assert!(persons(&window("Windows Security", "SecHealthUI")).is_some());
        for w in [window("Consent UI for administrative applications", "consent"), window("1Password", "1Password")] {
            assert!(is_the_persons(&persons(&w).unwrap()).is_some());
        }
        assert!(is_the_persons(crate::hands::SECRET).is_some() && is_the_persons("there is no such button").is_none());
        assert!(persons(&window("Notepad", "notepad")).is_none());
        assert!(persons(&window("Terminal", "gnome-terminal-server")).is_none());
        assert!(runs_commands(&window("Windows Terminal", "WindowsTerminal")) && !runs_commands(&window("Paint", "mspaint")));
    }

    #[test]
    fn one_program_under_two_names() {
        for (a, b) in [("notepad", "Notepad"), ("Excel", "Microsoft Excel"), ("calc", "Calculator"), ("notepad.exe", "Notepad"), ("Visual Studio Code", "visual studio code"), ("google-chrome", "Google Chrome")] {
            assert!(same_program(a, b) && same_program(b, a), "{a} {b}");
        }
        for (a, b) in [("", "Notepad"), ("Paint", "Notepad"), ("Word", "Paint"), ("st", "Steam")] {
            assert!(!same_program(a, b), "{a} {b}");
        }
    }
}
