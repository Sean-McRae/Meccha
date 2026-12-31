//! `/appearance` (and `/theme`): how Meccha looks and how much it moves.

use super::*;
use crate::input::Key;
use crate::motion::{self, Motion};
use theme::characters::{CANVASES, CHARACTERS};
use theme::look::{Canvas, Choice, Mode};

const MODES: [Mode; 3] = [Mode::Auto, Mode::Light, Mode::Dark];
const MOTIONS: [Motion; 3] = [Motion::Full, Motion::Subtle, Motion::Off];

pub(crate) fn look_command(agent: &Agent, args: &str, line: &str, color: bool) -> Result<()> {
    let words: Vec<String> = args.to_ascii_lowercase().replace("screen reader", "screen-reader").split_whitespace().map(str::to_string).collect();
    match words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] if picker_available() && !live::on() => pick_look(agent, line, color),
        [] | ["list"] => {
            print_looks(color);
            Ok(())
        }
        ["motion"] => {
            out_kv(&[("motion", motion_now())], color);
            Ok(())
        }
        ["motion", "auto" | "default"] => save_motion(None, color),
        ["motion", word] => match Motion::parse(word) {
            Some(motion) => save_motion(Some(motion), color),
            None => {
                out_err_hint(&format!("Unknown motion {word}"), "full, subtle, off or auto", color);
                Ok(())
            }
        },
        ["screen-reader", word @ ("on" | "off")] => {
            let on = *word == "on";
            crate::config::update_app_config(|app| app.screen_reader = on.then_some(true))?;
            motion::settings_changed();
            out_ok(if motion::screen_reader() { "Screen reader mode is on: plain lines, nothing moves" } else { "Screen reader mode is off" }, color);
            pinned_note(on == motion::screen_reader(), color);
            Ok(())
        }
        ["screen-reader", ..] => {
            out_usage("/appearance screen-reader on|off", color);
            Ok(())
        }
        _ => change_look(agent, args, line, color),
    }
}

/// `subtle (the default over ssh)`.
fn motion_now() -> String {
    let default = if motion::is_default() { " (the default here)" } else { "" };
    format!("{}{default}", motion::level().name())
}

fn save_motion(motion: Option<Motion>, color: bool) -> Result<()> {
    crate::config::update_app_config(|app| app.motion = motion.map(|m| m.name().to_string()))?;
    motion::settings_changed();
    out_ok(&format!("Motion is {}", motion_now()), color);
    pinned_note(motion.is_none_or(|m| m == motion::level()), color);
    Ok(())
}

/// The setting is saved, but this start has its own.
fn pinned_note(in_force: bool, color: bool) {
    if !in_force {
        out_note("Saved, but a MECCHA_ variable or the screen reader mode decides here", color);
    }
}

fn print_looks(color: bool) {
    out_heading("Appearance", color);
    out_kv(&[("theme", theme::choice().describe()), ("motion", motion_now())], color);
    let row = |name: &str, about: &str| (String::new(), theme::paint_hex(theme::TEXT, name, color), about.to_string());
    write_out("\n");
    out_list(&CHARACTERS.iter().map(|c| row(c.name, c.about)).collect::<Vec<_>>(), color);
    write_out("\n");
    let canvases = CANVASES.iter().map(|(name, about, _)| row(name, about));
    out_list(&[row("light", "Always light"), row("dark", "Always dark"), row("auto", if live::on() { "As the system is" } else { "As the terminal is" })].into_iter().chain(canvases).collect::<Vec<_>>(), color);
    write_out("\n");
    out_note("/appearance <name> to switch · #102a3a for a background of your own · motion full, subtle or off", color);
    if live::on() {
        let now = theme::choice();
        let canvas = now.canvas.name();
        let act = |name: &str| [page::action("Use", format!("/appearance {name}"))];
        let themes = CHARACTERS.iter().map(|c| json!({"name": c.name, "about": c.about, "current": c.name == now.theme.name, "actions": act(c.name)}));
        let modes = MODES.iter().map(|m| json!({"name": m.name(), "current": *m == now.mode, "actions": act(m.name())}));
        let canvases = CANVASES.iter().map(|(name, about, _)| json!({"name": name, "about": about, "current": *name == canvas, "actions": act(name)}));
        let motions = MOTIONS.iter().map(|m| json!({"name": m.name(), "current": *m == motion::level(), "actions": act(&format!("motion {}", m.name()))}));
        let reader = |to: &str| page::action(&format!("Screen reader {to}"), format!("/appearance screen-reader {to}"));
        page::data("appearance", json!({
            "themes": themes.collect::<Vec<_>>(), "modes": modes.collect::<Vec<_>>(), "backgrounds": canvases.collect::<Vec<_>>(), "motion": motions.collect::<Vec<_>>(),
            "background": canvas, "screen_reader": motion::screen_reader(), "actions": [reader(if motion::screen_reader() { "off" } else { "on" })],
        }));
    }
}

/// `/appearance WORDS`: a theme, `light`, `dark` or `auto`, a canvas, a
/// color. All of them are understood, or nothing changes.
fn change_look(agent: &Agent, words: &str, echo: &str, color: bool) -> Result<()> {
    let mut choice = theme::choice();
    for word in words.split_whitespace().filter(|w| !w.eq_ignore_ascii_case("bg")) {
        if !choice.set(word) {
            if word.starts_with('#') || words.trim_start().to_ascii_lowercase().starts_with("bg ") {
                out_err("Use a 6-digit hex color, e.g. /theme bg #102a3a", color);
            } else {
                out_err_hint(&format!("Unknown theme {word}"), "/appearance list shows them; light, dark and auto work too", color);
            }
            return Ok(());
        }
    }
    save_look(agent, theme::active_canvas(), &choice, echo, color)
}

/// Use `choice` from now on and save it. `before` is the background on
/// screen: another one repaints it.
fn save_look(agent: &Agent, before: Option<theme::color::Rgb>, choice: &Choice, echo: &str, color: bool) -> Result<()> {
    crate::config::update_app_config(|app| {
        app.theme = Some(choice.theme.name.to_string());
        app.background = (choice.canvas != Canvas::Terminal).then(|| choice.canvas.name());
        app.theme_mode = (choice.mode != Mode::Auto).then(|| choice.mode.name().to_string());
    })?;
    theme::choose(choice);
    if color && theme::active_canvas() != before {
        theme::clear_screen(color);
        print_banner_compact(agent, color);
        // Repaint the command that the clear just wiped, so the transcript
        // still reads `> /theme` then its result.
        write_out("\n");
        write_out(&user_echo(echo, theme::glyph::USER, theme::MUTED, color));
        write_out("\n");
    }
    out_ok(&format!("Theme set to {}", choice.describe()), color);
    Ok(())
}

// ── The dialog ──────────────────────────────────────────────────────────────

/// Pick with a live preview: whatever the pointer or a key changes is used
/// at once. Enter keeps it, Esc brings back what was.
fn pick_look(agent: &Agent, line: &str, color: bool) -> Result<()> {
    let Some(mut dialog) = crate::select::Dialog::open(color) else { return Ok(()) };
    // The terminal may have changed its colors since the session began.
    theme::backdrop::ask_again();
    let (before, before_motion, canvas) = (theme::choice(), motion::level(), theme::active_canvas());
    let mut picker = Picker::new(before.clone(), before_motion);
    let started = std::time::Instant::now();
    let kept = loop {
        dialog.draw(|width, height| picker.frame(started.elapsed(), width, height, color));
        match dialog.read_key(motion::tick().min(std::time::Duration::from_millis(250))) {
            Ok(None) => continue,
            Ok(Some(Key::Enter)) => break true,
            Ok(Some(Key::Esc | Key::Ctrl('c' | 'd'))) | Err(()) => break false,
            Ok(Some(key)) => {
                if picker.key(&key) {
                    theme::choose(&picker.choice);
                    motion::preview(picker.motion);
                }
            }
        }
    };
    if !kept {
        theme::choose(&before);
        motion::preview(before_motion);
        drop(dialog);
        return Ok(());
    }
    drop(dialog);
    if picker.motion != before_motion {
        crate::config::update_app_config(|app| app.motion = Some(picker.motion.name().to_string()))?;
    }
    if picker.choice == before && picker.motion != before_motion {
        out_ok(&format!("Motion is {}", motion_now()), color);
        return Ok(());
    }
    save_look(agent, canvas, &picker.choice, line, color)
}

struct Picker {
    choice: Choice,
    motion: Motion,
    canvases: Vec<Canvas>,
}

impl Picker {
    fn new(choice: Choice, motion: Motion) -> Self {
        let mut canvases = vec![Canvas::Terminal, Canvas::Theme];
        canvases.extend(CANVASES.iter().map(|(name, _, rgb)| Canvas::Named(name, *rgb)));
        // A color of the user's own is one more to go back to.
        if !canvases.contains(&choice.canvas) {
            canvases.push(choice.canvas.clone());
        }
        Self { choice, motion, canvases }
    }

    /// True when the key changed something.
    fn key(&mut self, key: &Key) -> bool {
        fn step<T: PartialEq + Clone>(all: &[T], now: &T, by: usize) -> T {
            let at = all.iter().position(|one| one == now).unwrap_or(0);
            all[(at + by) % all.len()].clone()
        }
        let names: Vec<&str> = CHARACTERS.iter().map(|c| c.name).collect();
        let theme_by = |by: usize| {
            let name = step(&names, &self.choice.theme.name, by);
            CHARACTERS.iter().find(|c| c.name == name).unwrap_or(self.choice.theme)
        };
        match key {
            Key::Up | Key::BackTab | Key::Ctrl('p') | Key::Char('k') => self.choice.theme = theme_by(names.len() - 1),
            Key::Down | Key::Tab | Key::Ctrl('n') | Key::Char('j') => self.choice.theme = theme_by(1),
            Key::Right => self.choice.set_mode(step(&MODES, &self.choice.mode, 1)),
            Key::Left => self.choice.set_mode(step(&MODES, &self.choice.mode, MODES.len() - 1)),
            Key::Char('b') => self.choice.set_canvas(step(&self.canvases, &self.choice.canvas, 1)),
            Key::Char('m') => self.motion = step(&MOTIONS, &self.motion, 1),
            _ => return false,
        }
        true
    }

    fn frame(&self, elapsed: std::time::Duration, width: usize, height: usize, color: bool) -> Vec<String> {
        const LIST: usize = 30;
        const SAMPLE: usize = 40;
        let room = crate::select::body_width(width);
        let beside = room >= LIST + 2 + SAMPLE;
        let mut themes: Vec<String> = Vec::new();
        for theme in CHARACTERS {
            let chosen = theme.name == self.choice.theme.name;
            let pointer = if chosen { theme::paint_bold(theme::BRAND_BRIGHT, theme::glyph::POINTER, color) } else { " ".into() };
            let name = theme::style_hex(Some(if chosen { theme::BRAND_BRIGHT } else { theme::TEXT }), None, if chosen { "1" } else { "" }, &format!("{:<9}", theme.name), color);
            let about = theme::wrap_plain(theme.about, if beside { LIST - 11 } else { room.saturating_sub(11).max(10) });
            for (n, part) in about.iter().enumerate() {
                let head = if n == 0 { format!("{pointer} {name}") } else { " ".repeat(11) };
                themes.push(format!("{head}{}", theme::paint_hex(theme::MUTED, part, color)));
            }
        }
        let sample = sample(elapsed, if beside { room - LIST - 2 } else { room }, color);
        let mut rows = Vec::new();
        if beside {
            for n in 0..themes.len().max(sample.len()) {
                let left = themes.get(n).map(String::as_str).unwrap_or("");
                rows.push(format!("{}  {}", theme::pad_visible(left, LIST), sample.get(n).map(String::as_str).unwrap_or("")));
            }
        } else {
            rows.extend(themes);
            // The sample goes first on a short screen: the whole screen
            // shows the colors already.
            if rows.len() + sample.len() + 11 <= height {
                rows.push(String::new());
                rows.extend(sample);
            }
        }
        rows.push(String::new());
        let own = self.choice.theme.own_colors;
        let of = |names: &[&str], now: &str| {
            let shown = |name: &&str| if *name == now { theme::paint_bold(theme::BRAND_BRIGHT, &format!("‹{name}›"), color) } else { theme::paint_hex(theme::MUTED, name, color) };
            names.iter().map(shown).collect::<Vec<_>>().join("  ")
        };
        let label = |text: &str| theme::paint_hex(theme::TEXT, &format!("{text:<12}"), color);
        let muted = |text: &str| theme::paint_hex(theme::MUTED, text, color);
        if own {
            rows.push(format!("{}{}", label("Light, dark"), muted("as your terminal is")));
            rows.push(format!("{}{}", label("Background"), muted("your terminal's")));
        } else {
            rows.push(format!("{}{}", label("Light, dark"), of(&MODES.map(Mode::name), self.choice.mode.name())));
            let canvas = self.choice.canvas.name();
            // The other form than the terminal's stands on its own.
            let painted = self.choice.canvas == Canvas::Terminal && theme::active_canvas().is_some();
            let why = if painted { muted("  painted, as the terminal is not") } else { String::new() };
            rows.push(format!("{}{}{why}", label("Background"), of(&[&canvas], &canvas)));
        }
        rows.push(format!("{}{}", label("Motion"), of(&MOTIONS.map(Motion::name), self.motion.name())));
        let hints = [("b", "background"), ("m", "motion"), ("↑↓", "theme"), ("←→", "light/dark"), ("enter", "to keep"), ("esc", "to go back")];
        crate::select::framed("Appearance", &rows, &hints, width, color)
    }
}

/// What a turn looks like in the colors of now.
fn sample(elapsed: std::time::Duration, width: usize, color: bool) -> Vec<String> {
    let mut rows = Vec::new();
    let said = theme::pad_visible("> fix the parser", width);
    let banded = color && theme::depth() > theme::Depth::Ansi16;
    rows.push(if banded { theme::paint_bg(theme::INACTIVE, theme::BAND, &said, true) } else { theme::paint_hex(theme::INACTIVE, &said, color) });
    rows.push(format!("{} {}{}", theme::paint_hex(theme::SUCCESS, theme::glyph::BULLET, color), theme::paint_bold(theme::TEXT, "Update", color), theme::paint_hex(theme::TEXT, "(src/parser.rs)", color)));
    let diff = "@@ -12,2 +12,2 @@\n fn next(&mut self) {\n-    let c = self.peek();\n+    let c = self.bump();\n";
    rows.extend(crate::render::diff_rows(diff, width.saturating_sub(2), color).2.into_iter().map(|row| format!("  {row}")));
    let facts = [(theme::SUCCESS, "✓ 63 passed"), (theme::ERROR, "✗ 1 failed"), (theme::WARNING, "⚠ slow")];
    rows.push(facts.map(|(hex, text)| theme::paint_hex(hex, text, color)).join("  "));
    let ramp = theme::voice_ramp();
    let voice: String = [1, 3, 6, 7, 5, 2, 1, 3, 7, 6, 4, 2].iter().map(|level| ramp[*level]).collect();
    rows.push(format!("{} {}  {}", theme::working_mark(elapsed, color), theme::paint_hex(theme::BRAND, "Reading…", color), theme::paint_hex(theme::MODE_VOICE, &format!("● {voice}"), color)));
    rows.iter().map(|row| theme::truncate_visible(row, width)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_change_one_thing_each_and_the_frame_fits() {
        let mut picker = Picker::new(Choice::default(), Motion::Full);
        assert!(picker.key(&Key::Down) && picker.key(&Key::Right) && picker.key(&Key::Char('m')));
        assert_eq!((picker.choice.describe().as_str(), picker.motion), ("paper · light", Motion::Subtle));
        // On to the theme's own background, then one that is dark.
        assert!(picker.key(&Key::Char('b')) && picker.key(&Key::Char('b')));
        assert_eq!(picker.choice.describe(), "paper · midnight");
        assert!(picker.key(&Key::Up) && picker.key(&Key::Up));
        assert_eq!(picker.choice.theme.name, "terminal");
        assert!(!picker.key(&Key::Char('x')));
        for (width, height) in [(140, 40), (100, 30), (60, 24), (40, 20)] {
            let rows = picker.frame(std::time::Duration::ZERO, width, height, false);
            assert!(rows.len() < height, "{} rows at {width}x{height}", rows.len());
            assert!(rows.iter().all(|row| theme::visible_width(row) < width), "{rows:#?}");
        }
    }
}
