//! The themes. Each is a character with a light and a dark form. A palette
//! says which color a token has in that form; what it leaves out keeps the
//! value the token is named by.

use super::color::Rgb;
use super::*;

pub type Palette = &'static [(&'static str, &'static str)];

/// One theme.
#[derive(Debug)]
pub struct Character {
    /// As in the settings and `/appearance NAME`.
    pub name: &'static str,
    pub about: &'static str,
    pub dark: Form,
    pub light: Form,
    /// Painted with the user's own sixteen colors, never on a canvas.
    pub own_colors: bool,
    /// The frames of the working mark (see [`super::working_mark`]) and how
    /// long each stays, in milliseconds. Every frame is one column wide.
    pub mark: (&'static [&'static str], u64),
    /// A voice from silent to loud, where the terminal has such glyphs.
    pub voice: [char; 8],
    /// The fox's coat, `None` for a welcome in words only.
    pub coat: Option<crate::mascot::Coat>,
}

#[derive(Debug)]
pub struct Form {
    pub palette: Palette,
    /// The background, when the theme paints one.
    pub canvas: Rgb,
}

const BLOCKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

pub static CHARACTERS: &[Character] = &[
    Character {
        name: "fox",
        about: "Teal and amber",
        dark: Form { palette: &[], canvas: (0x0d, 0x15, 0x17) },
        light: Form { palette: FOX_LIGHT, canvas: (0xf7, 0xfb, 0xfa) },
        own_colors: false,
        // A tail sweeping round.
        mark: (&["⠁", "⠉", "⠙", "⠸", "⠴", "⠤", "⠄"], 125),
        voice: BLOCKS,
        coat: Some(crate::mascot::TEAL),
    },
    Character {
        name: "paper",
        about: "Ink, quiet",
        dark: Form { palette: PAPER_DARK, canvas: (0x1b, 0x1a, 0x17) },
        light: Form { palette: PAPER_LIGHT, canvas: (0xf8, 0xf4, 0xea) },
        own_colors: false,
        mark: (&["·", "•", "●", "•"], 300),
        voice: ['⡀', '⡀', '⡄', '⡄', '⡆', '⡆', '⡇', '⡇'],
        coat: Some(crate::mascot::INK),
    },
    Character {
        name: "signal",
        about: "Blue and orange, for every kind of color vision",
        dark: Form { palette: SIGNAL_DARK, canvas: (0x0e, 0x13, 0x1a) },
        light: Form { palette: SIGNAL_LIGHT, canvas: (0xf7, 0xf9, 0xfc) },
        own_colors: false,
        mark: (&["◐", "◓", "◑", "◒"], 160),
        voice: BLOCKS,
        coat: Some(crate::mascot::BLUE),
    },
    Character {
        name: "terminal",
        about: "The sixteen colors of your terminal",
        dark: Form { palette: &[], canvas: (0x0d, 0x15, 0x17) },
        light: Form { palette: FOX_LIGHT, canvas: (0xf7, 0xfb, 0xfa) },
        own_colors: true,
        mark: (&["|", "/", "-", "\\"], 125),
        voice: ['_', '.', ':', '-', '=', '+', '*', '#'],
        coat: None,
    },
];

const FOX_LIGHT: Palette = &[
    (TEXT, "1b2529"),
    (INACTIVE, "4d5560"),
    (MUTED, "5c6470"),
    (SUBTLE, "7f8690"),
    (BRAND, "0b6b63"),
    (BRAND_BRIGHT, "08736a"),
    (AMBER, "95480a"),
    (LAVENDER, "4f4fc4"),
    (MAGENTA, "a92f79"),
    (SUCCESS, "17702f"),
    (ERROR, "b91c28"),
    (WARNING, "835800"),
    (MODE_PLAN, "0f6f67"),
    (MODE_ACCEPT, "6a35c9"),
    (MODE_VOICE, "994000"),
    (BAND, "e9efef"),
    (DIFF_ADD_BG, "d3f5db"),
    (DIFF_DEL_BG, "ffe3e1"),
    (DIFF_ADD_WORD, "9fe3b0"),
    (DIFF_DEL_WORD, "ffbfbb"),
    (DIFF_ADD_DIM, "e6f2e9"),
    (DIFF_DEL_DIM, "f7e8e7"),
    (CODE_KEYWORD, "6a35c9"),
    (CODE_STRING, "116329"),
    (CODE_NUMBER, "8a3500"),
];

const PAPER_DARK: Palette = &[
    (TEXT, "ebe5d8"),
    (INACTIVE, "bdb6a7"),
    (MUTED, "a69f90"),
    (SUBTLE, "817b6e"),
    (BRAND, "a9c1de"),
    (BRAND_BRIGHT, "cbdcf0"),
    (AMBER, "e3ad62"),
    (LAVENDER, "c3b8e6"),
    (MAGENTA, "e29ac0"),
    (SUCCESS, "9dbf8b"),
    (ERROR, "ec8b7c"),
    (WARNING, "e6b450"),
    (MODE_PLAN, "8fb0b5"),
    (MODE_ACCEPT, "c6a9e0"),
    (MODE_VOICE, "f0a868"),
    (BAND, "2f2c27"),
    (DIFF_ADD_BG, "31432c"),
    (DIFF_DEL_BG, "54302b"),
    (DIFF_ADD_WORD, "486440"),
    (DIFF_DEL_WORD, "7b463e"),
    (DIFF_ADD_DIM, "363a31"),
    (DIFF_DEL_DIM, "463733"),
    (CODE_KEYWORD, "c3b8e6"),
    (CODE_STRING, "b5cc9b"),
    (CODE_NUMBER, "e0a583"),
];

const PAPER_LIGHT: Palette = &[
    (TEXT, "23211c"),
    (INACTIVE, "4f4a40"),
    (MUTED, "625c50"),
    (SUBTLE, "857f71"),
    (BRAND, "234a78"),
    (BRAND_BRIGHT, "2f5f96"),
    (AMBER, "844800"),
    (LAVENDER, "564a92"),
    (MAGENTA, "8f2f66"),
    (SUCCESS, "33662a"),
    (ERROR, "a32a1f"),
    (WARNING, "7a5400"),
    (MODE_PLAN, "2c6268"),
    (MODE_ACCEPT, "6b3f99"),
    (MODE_VOICE, "964200"),
    (BAND, "f0ebdf"),
    (DIFF_ADD_BG, "dcebcf"),
    (DIFF_DEL_BG, "f6dcd4"),
    (DIFF_ADD_WORD, "b5d69c"),
    (DIFF_DEL_WORD, "ecb5a6"),
    (DIFF_ADD_DIM, "e6ebda"),
    (DIFF_DEL_DIM, "f0e2da"),
    (CODE_KEYWORD, "6b3f99"),
    (CODE_STRING, "33662a"),
    (CODE_NUMBER, "8a4b00"),
];

const SIGNAL_DARK: Palette = &[
    (TEXT, "eef2f7"),
    (INACTIVE, "b3bbc6"),
    (MUTED, "9ca4b0"),
    (SUBTLE, "777f8b"),
    (BRAND, "56b4e9"),
    (BRAND_BRIGHT, "9bd4f5"),
    (AMBER, "f0e442"),
    (LAVENDER, "b9b4ff"),
    (MAGENTA, "e79ac6"),
    (SUCCESS, "3fc9a0"),
    (ERROR, "ff8a3d"),
    (WARNING, "f0d23a"),
    (MODE_PLAN, "5fa8a0"),
    (MODE_ACCEPT, "c9a2ff"),
    (MODE_VOICE, "ffd21f"),
    (BAND, "28303a"),
    (DIFF_ADD_BG, "143f6b"),
    (DIFF_DEL_BG, "6a3208"),
    (DIFF_ADD_WORD, "1f619f"),
    (DIFF_DEL_WORD, "964a10"),
    (DIFF_ADD_DIM, "2f4052"),
    (DIFF_DEL_DIM, "4f3b2c"),
    (CODE_KEYWORD, "c9a2ff"),
    (CODE_STRING, "7fd1c0"),
    (CODE_NUMBER, "f0d23a"),
];

const SIGNAL_LIGHT: Palette = &[
    (TEXT, "1a2230"),
    (INACTIVE, "4a5360"),
    (MUTED, "59626f"),
    (SUBTLE, "7e8794"),
    (BRAND, "00629b"),
    (BRAND_BRIGHT, "0072b2"),
    (AMBER, "7a5c00"),
    (LAVENDER, "5548b8"),
    (MAGENTA, "9b3a76"),
    (SUCCESS, "006b50"),
    (ERROR, "b02a08"),
    (WARNING, "7d5a00"),
    (MODE_PLAN, "1c6d66"),
    (MODE_ACCEPT, "6a35c9"),
    (MODE_VOICE, "8a5a00"),
    (BAND, "e8eef5"),
    (DIFF_ADD_BG, "d6e9ff"),
    (DIFF_DEL_BG, "ffe4cc"),
    (DIFF_ADD_WORD, "a3cfff"),
    (DIFF_DEL_WORD, "ffc08a"),
    (DIFF_ADD_DIM, "e6eef7"),
    (DIFF_DEL_DIM, "f7eadf"),
    (CODE_KEYWORD, "6a35c9"),
    (CODE_STRING, "116355"),
    (CODE_NUMBER, "8a4300"),
];

/// Backgrounds to put any theme on, by the names Meccha's first themes had.
pub static CANVASES: &[(&str, &str, Rgb)] = &[
    ("midnight", "Deep navy", (0x0b, 0x12, 0x20)),
    ("graphite", "Neutral charcoal", (0x14, 0x16, 0x1c)),
    ("forest", "Deep green", (0x0b, 0x19, 0x15)),
    ("plum", "Deep violet", (0x1b, 0x10, 0x26)),
    ("ocean", "Deep blue", (0x07, 0x1b, 0x2a)),
];
