//! What Meccha looks like right now: the user's choice (theme, light or
//! dark, canvas) worked out against the terminal it runs in. Every color in
//! the program comes from here, so there is one answer to "is it light?".

use super::characters::{Character, Form, CANVASES, CHARACTERS};
use super::color::{is_light, mix, parse_hex, readable, Rgb};
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// As the terminal is.
    #[default]
    Auto,
    Light,
    Dark,
}

impl Mode {
    pub fn parse(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn light(self) -> Option<bool> {
        match self {
            Self::Auto => None,
            Self::Light => Some(true),
            Self::Dark => Some(false),
        }
    }
}

/// The background behind everything Meccha prints.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Canvas {
    /// The terminal's own.
    #[default]
    Terminal,
    /// The theme's.
    Theme,
    /// One of [`CANVASES`].
    Named(&'static str, Rgb),
    Custom(Rgb),
}

impl Canvas {
    pub fn parse(word: &str) -> Option<Self> {
        let word = word.trim().to_ascii_lowercase();
        match word.as_str() {
            "terminal" | "default" | "off" | "none" | "" => return Some(Self::Terminal),
            "theme" => return Some(Self::Theme),
            _ => {}
        }
        let rgb = parse_hex(&word);
        match CANVASES.iter().find(|(name, _, canvas)| *name == word || rgb == Some(*canvas)) {
            Some((name, _, rgb)) => Some(Self::Named(name, *rgb)),
            None => rgb.map(Self::Custom),
        }
    }

    /// As in the settings.
    pub fn name(&self) -> String {
        match self {
            Self::Terminal => "terminal".into(),
            Self::Theme => "theme".into(),
            Self::Named(name, _) => (*name).into(),
            Self::Custom(rgb) => format!("#{}", color::to_hex(*rgb)),
        }
    }

    fn fixed(&self) -> Option<Rgb> {
        match self {
            Self::Named(_, rgb) | Self::Custom(rgb) => Some(*rgb),
            _ => None,
        }
    }
}

/// What the user chose.
#[derive(Clone, Debug)]
pub struct Choice {
    pub theme: &'static Character,
    pub mode: Mode,
    pub canvas: Canvas,
}

impl Default for Choice {
    fn default() -> Self {
        Self { theme: &CHARACTERS[0], mode: Mode::Auto, canvas: Canvas::Terminal }
    }
}

impl PartialEq for Choice {
    fn eq(&self, other: &Self) -> bool {
        self.theme.name == other.theme.name && self.mode == other.mode && self.canvas == other.canvas
    }
}

impl Choice {
    /// The user's settings: `theme`, `background` and `theme_mode`. The
    /// names of earlier versions (a canvas as the theme, `custom` with a
    /// background, `light` or `dark`) keep their meaning.
    pub fn from_settings(theme: Option<&str>, background: Option<&str>, mode: Option<&str>) -> Self {
        let mut choice = Self::default();
        if let Some(theme) = theme {
            choice.set(theme);
        }
        if let Some(canvas) = background.and_then(Canvas::parse) {
            choice.canvas = canvas;
        }
        if let Some(mode) = mode.and_then(Mode::parse) {
            choice.mode = mode;
        }
        choice
    }

    /// Change what `word` names: a theme, `light`, `dark` or `auto`, a
    /// canvas or a hex color. False when it names nothing.
    pub fn set(&mut self, word: &str) -> bool {
        let word = word.trim().to_ascii_lowercase();
        if matches!(word.as_str(), "default" | "meccha" | "off" | "none") {
            *self = Self::default();
        } else if let Some(theme) = CHARACTERS.iter().find(|c| c.name == word) {
            self.theme = theme;
        } else if let Some(mode) = Mode::parse(&word) {
            self.set_mode(mode);
        } else if let Some(canvas @ (Canvas::Named(..) | Canvas::Custom(_))) = Canvas::parse(&word) {
            self.set_canvas(canvas);
        } else {
            return false;
        }
        true
    }

    /// Light or dark, giving up a canvas that is the other one.
    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        if self.canvas.fixed().zip(mode.light()).is_some_and(|(canvas, light)| is_light(canvas) != light) {
            self.canvas = Canvas::Terminal;
        }
    }

    /// A background; one of a fixed color decides light or dark itself.
    pub fn set_canvas(&mut self, canvas: Canvas) {
        if canvas.fixed().is_some() {
            self.mode = Mode::Auto;
        }
        self.canvas = canvas;
    }

    /// `fox`, `paper · light`, `fox · midnight`.
    pub fn describe(&self) -> String {
        let mut out = self.theme.name.to_string();
        if self.mode != Mode::Auto {
            out.push_str(&format!(" · {}", self.mode.name()));
        }
        match &self.canvas {
            Canvas::Terminal => {}
            Canvas::Theme => out.push_str(" · own background"),
            canvas => out.push_str(&format!(" · {}", canvas.name())),
        }
        out
    }
}

/// What is known of the terminal's background.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Terminal {
    /// Its color, when it told us.
    pub background: Option<Rgb>,
    /// Light or dark, from `MECCHA_THEME` or `COLORFGBG`.
    pub hint: Option<bool>,
}

/// `fg;bg`: background 7 and 9 to 15 are light.
fn light_hint(colorfgbg: Option<&str>) -> Option<bool> {
    let background = colorfgbg?.rsplit(';').next()?.trim().parse::<u8>().ok()?;
    Some(background == 7 || (9..=15).contains(&background))
}

/// How much contrast a token needs with what it stands on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Kind {
    Word,
    /// Rules, gutters, connectors.
    Mark,
    /// A background with its own text on it.
    Band,
}

impl Kind {
    pub(super) fn least(self) -> f64 {
        if self == Kind::Word { 4.5 } else { 3.0 }
    }
}

pub(super) const TOKENS: &[(&str, Kind)] = &[
    (TEXT, Kind::Word),
    (INACTIVE, Kind::Word),
    (MUTED, Kind::Word),
    (SUBTLE, Kind::Mark),
    (BRAND, Kind::Word),
    (BRAND_BRIGHT, Kind::Word),
    (AMBER, Kind::Word),
    (LAVENDER, Kind::Word),
    (MAGENTA, Kind::Word),
    (SUCCESS, Kind::Word),
    (ERROR, Kind::Word),
    (WARNING, Kind::Word),
    (MODE_PLAN, Kind::Word),
    (MODE_ACCEPT, Kind::Word),
    (MODE_VOICE, Kind::Word),
    (CODE_KEYWORD, Kind::Word),
    (CODE_STRING, Kind::Word),
    (CODE_NUMBER, Kind::Word),
    (BAND, Kind::Band),
    (DIFF_ADD_BG, Kind::Band),
    (DIFF_DEL_BG, Kind::Band),
    (DIFF_ADD_WORD, Kind::Band),
    (DIFF_DEL_WORD, Kind::Band),
    (DIFF_ADD_DIM, Kind::Band),
    (DIFF_DEL_DIM, Kind::Band),
];

/// A choice worked out for one terminal.
#[derive(Clone, Debug)]
pub struct Look {
    pub choice: Choice,
    pub light: bool,
    /// Painted behind everything; `None` leaves the terminal's own.
    pub canvas: Option<Rgb>,
    /// What the text stands on, as far as is known.
    pub backdrop: Rgb,
    colors: Vec<(&'static str, Rgb)>,
}

impl Look {
    /// `paints`: whether Meccha paints the screen (a session does, a command
    /// that prints and ends does not).
    pub fn new(choice: &Choice, terminal: Terminal, paints: bool) -> Self {
        let theme = choice.theme;
        let form = |light: bool| -> &'static Form { if light { &theme.light } else { &theme.dark } };
        let known = terminal.background.map(is_light);
        let wanted = choice.mode.light();
        let light = if paints { wanted.or(known) } else { known.or(wanted) }.or(terminal.hint).unwrap_or(false);
        let canvas = match &choice.canvas {
            _ if !paints || theme.own_colors => None,
            Canvas::Theme => Some(form(light).canvas),
            // A form the terminal is not known to have needs its own
            // background.
            Canvas::Terminal => wanted.filter(|_| known.or(terminal.hint) != wanted).map(|_| form(light).canvas),
            canvas => canvas.fixed(),
        };
        let light = canvas.map_or(light, is_light);
        let behind = canvas.or(terminal.background);
        let backdrop = behind.unwrap_or(if light { (255, 255, 255) } else { (0, 0, 0) });
        let palette = form(light).palette;
        let named = |token: &str| {
            let hex = palette.iter().find(|(name, _)| *name == token).map_or(token, |(_, hex)| hex);
            parse_hex(hex).unwrap_or((255, 255, 255))
        };
        // A faint lift of whatever is behind it.
        let band = behind.map(|behind| mix(behind, named(TEXT), if light { 0.06 } else { 0.1 }));
        let colors = TOKENS
            .iter()
            .map(|&(token, kind)| {
                let rgb = match (kind, behind, band) {
                    (Kind::Band, _, Some(band)) if token == BAND => band,
                    (Kind::Word | Kind::Mark, Some(behind), Some(band)) => {
                        let rgb = readable(named(token), behind, kind.least());
                        // These two are also written on the band.
                        if [INACTIVE, MUTED].contains(&token) { readable(rgb, band, kind.least()) } else { rgb }
                    }
                    _ => named(token),
                };
                (token, rgb)
            })
            .collect();
        Self { choice: choice.clone(), light, canvas, backdrop, colors }
    }

    /// The color of a token, or of any `rrggbb`.
    pub fn rgb(&self, token: &str) -> Rgb {
        if token == BACKDROP {
            return self.backdrop;
        }
        match self.colors.iter().find(|(name, _)| *name == token) {
            Some((_, rgb)) => *rgb,
            None => parse_hex(token).unwrap_or((255, 255, 255)),
        }
    }
}

static LOOK: RwLock<Option<Look>> = RwLock::new(None);
static PAINTS: AtomicBool = AtomicBool::new(false);

/// The terminal as known now: what it answered (or answered last time),
/// else what the environment says.
fn terminal() -> Terminal {
    let hint = said().and_then(Mode::light).or_else(|| light_hint(crate::voice::env::var("COLORFGBG").as_deref()));
    Terminal { background: backdrop::known(), hint }
}

/// `MECCHA_THEME`: `light` or `dark`, as the program was started with it (a
/// project cannot set this).
fn said() -> Option<Mode> {
    crate::voice::env::var("MECCHA_THEME").as_deref().and_then(Mode::parse)
}

/// The user's own settings. Tests never read them.
fn saved() -> Choice {
    let config = if cfg!(test) { Default::default() } else { crate::config::load_app_config().unwrap_or_default() };
    choice_in(&config)
}

fn choice_in(config: &crate::config::AppConfigFile) -> Choice {
    let mut choice = Choice::from_settings(config.theme.as_deref(), config.background.as_deref(), config.theme_mode.as_deref());
    if let Some(mode) = said() {
        choice.set_mode(mode);
    }
    choice
}

pub(super) fn with<T>(f: impl FnOnce(&Look) -> T) -> T {
    if let Some(look) = LOOK.read().unwrap_or_else(|p| p.into_inner()).as_ref() {
        return f(look);
    }
    let look = Look::new(&saved(), terminal(), PAINTS.load(Ordering::Relaxed));
    f(LOOK.write().unwrap_or_else(|p| p.into_inner()).get_or_insert(look))
}

/// Use `choice` from now on.
pub fn choose(choice: &Choice) {
    let look = Look::new(choice, terminal(), PAINTS.load(Ordering::Relaxed));
    *LOOK.write().unwrap_or_else(|p| p.into_inner()) = Some(look);
}

/// What is chosen now.
pub fn choice() -> Choice {
    with(|look| look.choice.clone())
}

/// A session begins: it may paint the background, by these settings.
pub fn open_session(config: &crate::config::AppConfigFile) {
    PAINTS.store(true, Ordering::Relaxed);
    choose(&choice_in(config));
}

/// The terminal said what its background is.
pub(super) fn terminal_changed() {
    let current = LOOK.read().unwrap_or_else(|p| p.into_inner()).as_ref().map(|look| look.choice.clone());
    if let Some(choice) = current {
        choose(&choice);
    }
}

#[cfg(test)]
mod tests {
    use super::super::color::{ansi256_rgb, contrast, rgb_to_256, to_hex};
    use super::*;

    fn hex(text: &str) -> Rgb {
        parse_hex(text).unwrap()
    }

    /// Backgrounds of terminals people use, dark then light.
    const TERMINALS: [&[&str]; 2] =
        [&["000000", "0c0c0c", "1e1e1e", "24283b", "282c34", "300a24"], &["ffffff", "fafafa", "f6f8fa", "fdf6e3"]];

    /// Every pair of a look: what is on the background, and the text on
    /// each band.
    fn check(look: &Look, behind: Rgb, what: &str) {
        for rounded in [false, true] {
            let shown = |rgb: Rgb| if rounded { ansi256_rgb(rgb_to_256(rgb)) } else { rgb };
            for (token, kind) in TOKENS {
                let (a, b, least) = match kind {
                    // Below truecolor a diff has colored text, not bands.
                    Kind::Band if rounded && *token != BAND => continue,
                    Kind::Band => (look.rgb(TEXT), look.rgb(token), 4.5),
                    kind => (look.rgb(token), behind, kind.least()),
                };
                let ratio = contrast(shown(a), shown(b));
                assert!(ratio >= least, "{what}: {token} is {} on {}, {ratio:.2}:1 (256 colors: {rounded})", to_hex(shown(a)), to_hex(shown(b)));
            }
            for token in [INACTIVE, MUTED] {
                let ratio = contrast(shown(look.rgb(token)), shown(look.rgb(BAND)));
                assert!(ratio >= 4.5, "{what}: {token} on the band, {ratio:.2}:1 (256 colors: {rounded})");
            }
        }
    }

    #[test]
    fn every_theme_reads_well_in_both_forms_and_depths() {
        for theme in CHARACTERS.iter().filter(|c| !c.own_colors) {
            for (mode, terminals) in [Mode::Dark, Mode::Light].into_iter().zip(TERMINALS) {
                let choice = Choice { theme, mode, canvas: Canvas::Terminal };
                // Not known: the palette itself must hold on all of them.
                let blind = Look::new(&choice, Terminal { background: None, hint: mode.light() }, true);
                assert_eq!((blind.canvas, blind.light), (None, mode == Mode::Light));
                for background in terminals {
                    let what = format!("{} {} on {background}", theme.name, mode.name());
                    check(&blind, hex(background), &what);
                    let told = Look::new(&choice, Terminal { background: Some(hex(background)), hint: None }, true);
                    assert_eq!(told.canvas, None);
                    check(&told, hex(background), &format!("{what}, known"));
                }
                let own = Look::new(&Choice { canvas: Canvas::Theme, ..choice }, Terminal::default(), true);
                assert_eq!(own.light, mode == Mode::Light);
                check(&own, own.canvas.unwrap(), &format!("{} {} on its canvas", theme.name, mode.name()));
            }
            for (name, _, rgb) in CANVASES {
                let look = Look::new(&Choice { theme, mode: Mode::Auto, canvas: Canvas::Named(name, *rgb) }, Terminal { background: Some((255, 255, 255)), hint: None }, true);
                assert!(!look.light, "the canvas decides, not the terminal");
                check(&look, *rgb, &format!("{} on {name}", theme.name));
            }
        }
    }

    /// Outcomes and roles must not depend on telling red from green: the
    /// theme for that is checked as people without one kind of cone see it.
    #[test]
    fn signal_reads_without_red_or_green() {
        // Machado, Oliveira and Fernandes 2009, full deficiency.
        const DEFICIENT: [[[f64; 3]; 3]; 2] = [
            [[0.152286, 1.052583, -0.204868], [0.114503, 0.786281, 0.099216], [-0.003882, -0.048116, 1.051998]],
            [[0.367322, 0.860646, -0.227968], [0.280085, 0.672501, 0.047413], [-0.011820, 0.042940, 0.968881]],
        ];
        let linear = |v: u8| {
            let v = v as f64 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        let lab = |rgb: Rgb, seen: &[[f64; 3]; 3]| {
            let c = [linear(rgb.0), linear(rgb.1), linear(rgb.2)];
            let [r, g, b] = seen.map(|row| row.iter().zip(c).map(|(m, v)| m * v).sum::<f64>().clamp(0.0, 1.0));
            let f = |t: f64| if t > 0.008856 { t.cbrt() } else { 7.787 * t + 16.0 / 116.0 };
            let x = f((0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.95047);
            let y = f(0.2126 * r + 0.7152 * g + 0.0722 * b);
            let z = f((0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.08883);
            [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
        };
        let signal = CHARACTERS.iter().find(|c| c.name == "signal").unwrap();
        for mode in [Mode::Dark, Mode::Light] {
            let look = Look::new(&Choice { theme: signal, mode, canvas: Canvas::Theme }, Terminal::default(), true);
            for seen in &DEFICIENT {
                for (one, other) in [(SUCCESS, ERROR), (BRAND, AMBER), (DIFF_ADD_BG, DIFF_DEL_BG)] {
                    let (a, b) = (lab(look.rgb(one), seen), lab(look.rgb(other), seen));
                    let apart = a.iter().zip(b).map(|(a, b)| (a - b).powi(2)).sum::<f64>().sqrt();
                    assert!(apart >= 15.0, "{} {one} and {other}: {apart:.0}", mode.name());
                }
            }
        }
    }

    #[test]
    fn any_custom_canvas_is_readable() {
        for canvas in ["102a3a", "fff4d6", "5b2333", "002b36", "e0c0ff"] {
            let look = Look::new(&Choice { canvas: Canvas::Custom(hex(canvas)), ..Choice::default() }, Terminal::default(), true);
            check(&look, hex(canvas), canvas);
        }
    }

    #[test]
    fn light_or_dark_is_one_answer() {
        let black = Terminal { background: Some((0, 0, 0)), hint: Some(true) };
        let unknown = Terminal::default();
        let hinted = Terminal { background: None, hint: Some(true) };
        let look = |mode, terminal, paints| Look::new(&Choice { mode, ..Choice::default() }, terminal, paints);
        // The terminal's own answer beats the hint; the hint beats nothing.
        assert!(!look(Mode::Auto, black, true).light && look(Mode::Auto, hinted, true).light && !look(Mode::Auto, unknown, true).light);
        // Light asked for on a black terminal is light, on a light canvas.
        let light = look(Mode::Light, black, true);
        assert!(light.light && light.canvas.is_some_and(is_light));
        // And on one that says nothing; not on one that is light already.
        assert!(look(Mode::Light, unknown, true).canvas.is_some_and(is_light));
        assert_eq!(look(Mode::Light, hinted, true).canvas, None);
        // A command that only prints cannot paint a background.
        let printed = look(Mode::Light, black, false);
        assert!(!printed.light && printed.canvas.is_none());
        assert_eq!([light_hint(Some("0;15")), light_hint(Some("0;default;7")), light_hint(Some("15;0")), light_hint(Some("x")), light_hint(None)], [Some(true), Some(true), Some(false), None, None]);
    }

    #[test]
    fn settings_of_earlier_versions_keep_their_meaning() {
        let read = |theme, background| Choice::from_settings(theme, background, None);
        assert_eq!(read(None, None), Choice::default());
        assert_eq!(read(Some("midnight"), Some("0b1220")).canvas.name(), "midnight");
        assert_eq!(read(Some("Plum"), None).canvas.name(), "plum");
        assert_eq!(read(Some("custom"), Some("#102a3a")).canvas, Canvas::Custom(hex("102a3a")));
        assert_eq!(read(None, Some("102a3a")).canvas, Canvas::Custom(hex("102a3a")));
        assert_eq!(read(Some("light"), None).mode, Mode::Light);
        assert_eq!(read(Some("no such theme"), Some("nonsense")), Choice::default());
    }

    #[test]
    fn a_word_changes_what_it_names() {
        let mut choice = Choice::default();
        assert!(choice.set("ocean") && choice.set("dark"));
        assert_eq!(choice.describe(), "fox · dark · ocean");
        assert!(choice.set("Paper"));
        assert_eq!(choice.describe(), "paper · dark · ocean");
        assert!(choice.set("fox"));
        // A dark canvas is no light look.
        assert!(choice.set("light"));
        assert_eq!(choice.describe(), "fox · light");
        assert!(!choice.set("zebra") && choice.set("off"));
        assert_eq!(choice, Choice::default());
    }
}
