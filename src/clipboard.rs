//! Copying text out of Meccha (`/copy`).
//!
//! The terminal's own clipboard escape (OSC 52) goes first: it works over
//! SSH and inside tmux, where no local tool can reach the user's clipboard.
//! Inside tmux the text also goes to tmux's buffer (`load-buffer -w`, which
//! forwards it to the outer terminal). A local clipboard tool, when one is
//! installed and has a display to talk to, is used as well.

use std::io::{IsTerminal, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How the text reached a clipboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// A local tool such as `wl-copy`, `xclip`, `pbcopy` or `clip.exe`.
    Tool(&'static str),
    /// tmux's paste buffer (and, through it, the outer terminal).
    Tmux,
    /// Only the OSC 52 escape was sent; whether it landed depends on the
    /// terminal.
    Terminal,
}

/// Standard base64 (RFC 4648, with padding).
pub fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The OSC 52 sequence that puts `text` on the system clipboard.
pub fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", base64(text.as_bytes()))
}

/// Run `program args…` with `input` on stdin; true when it exits 0 within
/// two seconds (clipboard tools that keep serving the selection fork first).
fn pipe_to(program: &str, args: &[&str], input: &[u8]) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(input).is_err() {
            let _ = child.kill();
            return false;
        }
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn is_wsl() -> bool {
    std::env::var_os("WSL_DISTRO_NAME").is_some()
        || std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .map(|release| release.to_ascii_lowercase().contains("microsoft"))
            .unwrap_or(false)
}

/// Copy with the first local clipboard tool that works here.
fn copy_with_tool(text: &str) -> Option<&'static str> {
    let has = |var: &str| std::env::var_os(var).is_some_and(|v| !v.is_empty());
    if cfg!(target_os = "macos") && pipe_to("pbcopy", &[], text.as_bytes()) {
        return Some("pbcopy");
    }
    if has("WAYLAND_DISPLAY") && pipe_to("wl-copy", &[], text.as_bytes()) {
        return Some("wl-copy");
    }
    if has("DISPLAY") {
        if pipe_to("xclip", &["-selection", "clipboard"], text.as_bytes()) {
            return Some("xclip");
        }
        if pipe_to("xsel", &["--clipboard", "--input"], text.as_bytes()) {
            return Some("xsel");
        }
    }
    if cfg!(windows) || is_wsl() {
        // clip.exe reads UTF-16LE without mangling anything outside ASCII
        // (with a byte-order mark it would keep the mark as a character).
        let mut utf16: Vec<u8> = Vec::new();
        for unit in text.encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        if pipe_to("clip.exe", &[], &utf16) {
            return Some("clip.exe");
        }
    }
    None
}

/// Put `text` on the clipboard every way available. Returns the routes
/// that took it, best first; empty when none could (no terminal, no tool).
pub fn copy(text: &str) -> Vec<Route> {
    let mut routes = Vec::new();
    if let Some(tool) = copy_with_tool(text) {
        routes.push(Route::Tool(tool));
    }
    if std::env::var_os("TMUX").is_some()
        && (pipe_to("tmux", &["load-buffer", "-w", "-"], text.as_bytes())
            || pipe_to("tmux", &["load-buffer", "-"], text.as_bytes()))
    {
        routes.push(Route::Tmux);
    }
    if std::io::stdout().is_terminal() {
        let mut out = std::io::stdout().lock();
        if out.write_all(osc52(text).as_bytes()).is_ok() && out.flush().is_ok() {
            routes.push(Route::Terminal);
        }
    }
    routes
}

/// Fenced code blocks in Markdown: (language, code), in order.
pub fn code_blocks(markdown: &str) -> Vec<(String, String)> {
    let mut blocks = Vec::new();
    let mut open: Option<(String, usize, String, Vec<&str>)> = None;
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let fence_len = trimmed.chars().take_while(|c| *c == '`' || *c == '~').count();
        let is_fence = fence_len >= 3 && trimmed[..fence_len].chars().all(|c| c == trimmed.as_bytes()[0] as char);
        match open.as_mut() {
            None if is_fence => {
                let fence = trimmed[..fence_len].to_string();
                let lang = trimmed[fence_len..].split_whitespace().next().unwrap_or("").to_string();
                open = Some((fence, indent, lang, Vec::new()));
            }
            None => {}
            // A closing fence: the same character, at least as long, nothing after.
            Some((fence, _, _, _))
                if is_fence
                    && fence_len >= fence.len()
                    && trimmed.starts_with(&fence[..1])
                    && trimmed[fence_len..].trim().is_empty() =>
            {
                let (_, _, lang, lines) = open.take().unwrap();
                blocks.push((lang, lines.join("\n")));
            }
            Some((_, indent, _, lines)) => {
                // Lines inside a fence lose the fence's own indentation.
                let strip = line.len() - line.trim_start_matches(' ').len();
                lines.push(&line[strip.min(*indent)..]);
            }
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64("é\n".as_bytes()), "w6kK");
        assert_eq!(osc52("hi"), "\x1b]52;c;aGk=\x07");
    }

    #[test]
    fn finds_fenced_code_blocks() {
        let md = "Intro\n\n```rust\nfn a() {\n    b();\n}\n```\n\ntext\n\n  ~~~\n  echo hi\n  ~~~\n\n````md\n```\nnested\n```\n````\n";
        let blocks = code_blocks(md);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0], ("rust".to_string(), "fn a() {\n    b();\n}".to_string()));
        assert_eq!(blocks[1], (String::new(), "echo hi".to_string()));
        assert_eq!(blocks[2].1, "```\nnested\n```");
        // An unclosed fence is not a block.
        assert!(code_blocks("```\nopen").is_empty());
    }
}
