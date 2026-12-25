//! The stage against a terminal: after any change, the screen must read as
//! if the frame had been drawn on it from scratch.

use super::*;
use rand::RngExt as _;

const COLS: usize = 40;
const ROWS: usize = 14;

fn terminal(rows: usize, cols: usize, scrollback: usize) -> vt100::Parser {
    let size = |n: usize| std::num::NonZero::new(n as u16).unwrap();
    vt100::Parser::new(size(rows), size(cols), scrollback)
}

struct Terminal {
    screen: vt100::Parser,
    stage: Stage,
    size: Size,
    sent: usize,
}

impl Terminal {
    fn new() -> Self {
        Self { screen: terminal(ROWS, COLS, 500), stage: Stage::new(), size: Size { cols: COLS, rows: ROWS }, sent: 0 }
    }

    fn feed(&mut self, bytes: String) -> String {
        self.sent = bytes.len();
        self.screen.process(bytes.as_bytes());
        bytes
    }

    fn show(&mut self, lines: &[&str], caret: Option<(usize, usize)>) -> String {
        self.frame(Frame { lines: lines.iter().map(|l| Line::from(*l)).collect(), caret, anchor: 0 })
    }

    fn frame(&mut self, frame: Frame) -> String {
        self.stage.set(frame);
        let bytes = self.stage.draw(Instant::now(), self.size);
        self.feed(bytes)
    }

    fn print(&mut self, text: &str) -> String {
        let bytes = self.stage.print(text, Instant::now(), self.size);
        self.feed(bytes)
    }

    fn rows(&self) -> Vec<String> {
        self.screen.screen().rows(0, self.size.cols as u16).map(|r| r.trim_end().to_string()).collect()
    }

    /// The rows on screen down to the last one with text.
    fn text(&self) -> Vec<String> {
        let mut rows = self.rows();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        rows
    }
}

#[test]
fn a_frame_sends_only_what_changed() {
    let mut t = Terminal::new();
    t.print("scrollback\n");
    t.show(&["\x1b[31mWorking\x1b[0m 1s", "────", "❯ draft", "────"], Some((2, 7)));
    assert_eq!(t.text(), ["scrollback", "Working 1s", "────", "❯ draft", "────"]);
    assert_eq!(t.screen.screen().cursor_position(), (3, 7));
    assert_eq!(t.show(&["\x1b[31mWorking\x1b[0m 1s", "────", "❯ draft", "────"], Some((2, 7))), "", "nothing changed");
    // A key: the character and nothing else.
    assert_eq!(t.show(&["\x1b[31mWorking\x1b[0m 1s", "────", "❯ draft!", "────"], Some((2, 8))), format!("{SYNC_BEGIN}!{SYNC_END}"));
    let sent = t.show(&["\x1b[31mWorking\x1b[0m 2s", "────", "❯ draft!", "────"], Some((2, 8)));
    assert!(sent.contains('2') && !sent.contains("draft") && !sent.contains("Work") && sent.len() < 60, "{sent:?}");
    assert_eq!(t.screen.screen().cursor_position(), (3, 8));
}

/// Random frames, prints, takes-back and narrow pictures, held or not.
#[test]
fn any_change_ends_in_the_expected_screen() {
    let mut rng = rand::rng();
    let pieces = ["a", "bc", " ", "  ", "日本", "e\u{301}", "\x1b[1m", "\x1b[0m", "\x1b[48;5;20m", "\x1b[38;2;9;8;7m", "─────", "x".repeat(30).leak(), "\u{1F44D}"];
    for _ in 0..400 {
        let mut t = Terminal::new();
        let mut above: Vec<String> = Vec::new();
        t.stage.hold(rng.random_range(0..2) == 0);
        // Rows the terminal has scrolled away; a region that shrinks does
        // not bring them back.
        let mut scrolled = 0;
        for _ in 0..14 {
            let lines: Vec<String> = (0..rng.random_range(1..9)).map(|_| (0..rng.random_range(0..7)).map(|_| pieces[rng.random_range(0..pieces.len())]).collect()).collect();
            let caret = (rng.random_range(0..3) > 0).then(|| (rng.random_range(0..lines.len()), rng.random_range(0..COLS)));
            let anchor = rng.random_range(0..=lines.len());
            let frame = Frame { lines: lines.iter().cloned().map(Line::from).collect(), caret, anchor };
            match rng.random_range(0..4) {
                0 => {
                    let count = rng.random_range(1..4);
                    let new: Vec<String> = (0..count).map(|_| format!("line {}", rng.random_range(0..1000))).collect();
                    t.stage.set(frame.clone());
                    t.print(&(new.join("\n") + "\n"));
                    above.extend(new);
                }
                _ => {
                    t.frame(frame.clone());
                }
            }
            let shown: Vec<String> = t.stage.shown.iter().map(|r| r.text().trim_end().to_string()).collect();
            // The region is the frame, in empty rows when held.
            let expected: Vec<String> = lines.iter().map(|l| Row::parse(l, COLS - 1).text().trim_end().to_string()).collect();
            assert!(shown.windows(expected.len()).any(|w| w == expected), "{shown:?} should hold {expected:?}");
            // And the screen is the text above, then the region.
            let mut screen: Vec<String> = above.iter().cloned().chain(shown).collect();
            scrolled = scrolled.max(screen.len().saturating_sub(ROWS));
            screen.drain(..scrolled);
            screen.resize(ROWS, String::new());
            assert_eq!(t.rows(), screen);
            // Styles, too: as drawn from scratch.
            let mut fresh = terminal(ROWS, COLS, 0);
            let mut other = Stage::new();
            other.set(Frame { lines: Vec::new(), ..Frame::default() });
            let mut all = String::new();
            for row in &t.stage.shown {
                write_cells(row, 0, row.width(), &mut all);
                all.push_str("\r\n");
            }
            fresh.process(all.as_bytes());
            let top = above.len() - scrolled;
            for (index, row) in t.stage.shown.iter().enumerate() {
                for col in 0..row.width() {
                    let cell = |p: &vt100::Parser, r: usize| p.screen().cell(r as u16, col as u16).map(|c| (c.contents().to_string(), c.fgcolor(), c.bgcolor(), c.bold()));
                    assert_eq!(cell(&t.screen, top + index), cell(&fresh, index), "row {index} col {col}");
                }
            }
            if let Some((row, col)) = caret {
                let cursor = t.screen.screen().cursor_position();
                assert!(!t.screen.screen().hide_cursor());
                assert_eq!(cursor.1 as usize, col.min(COLS - 1));
                let line = t.stage.line_at(cursor.0 as usize - top);
                assert_eq!(line, Some(row));
            } else {
                assert!(t.screen.screen().hide_cursor());
            }
        }
    }
}

#[test]
fn a_held_region_keeps_the_prompt_on_its_row() {
    let mut t = Terminal::new();
    t.stage.hold(true);
    let frame = |above: &[&str], below: &[&str]| Frame {
        lines: above.iter().chain(&["rule", "❯ "]).chain(below).map(|l| Line::from(*l)).collect(),
        caret: Some((above.len() + 1, 2)),
        anchor: above.len(),
    };
    let row = |t: &Terminal| t.screen.screen().cursor_position().0;
    t.print("one\ntwo\n");
    t.frame(frame(&["tool", "running"], &["footer"]));
    let at = row(&t);
    // A menu opens and closes, a tool ends: the prompt stays.
    t.frame(frame(&["tool", "running"], &["a", "b", "c"]));
    assert_eq!(row(&t), at);
    t.frame(frame(&[], &["footer"]));
    assert_eq!(row(&t), at);
    // What is printed takes the empty rows.
    t.print("tool done\n");
    assert_eq!(row(&t), at);
    t.print("more\n");
    assert_eq!(row(&t), at);
    assert_eq!(t.text(), ["one", "two", "tool done", "more", "rule", "❯", "footer"]);
    t.stage.hold(false);
    t.frame(frame(&[], &["footer"]));
    t.print("last\n");
    assert_eq!(t.text(), ["one", "two", "tool done", "more", "last", "rule", "❯", "footer"]);
}

#[test]
fn a_terminal_too_low_shows_the_bottom_of_the_frame() {
    let mut t = Terminal::new();
    t.print("above\n");
    let lines: Vec<String> = (0..30).map(|n| format!("row {n}")).collect();
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    t.show(&lines, Some((29, 3)));
    assert_eq!(t.text().last().map(String::as_str), Some("row 29"));
    assert_eq!(t.stage.shown.len(), ROWS - 1);
    assert_eq!(t.stage.line_at(0), Some(30 - (ROWS - 1)));
    t.show(&["one"], None);
    assert_eq!(t.text().last().map(String::as_str), Some("one"));
}

/// vt100 crops rows when it gets narrower; most terminals wrap them. This
/// one wraps: enough of a terminal to check where the region is found again.
#[test]
fn after_a_resize_the_region_is_found_and_drawn_once() {
    for (narrow, caret) in [(30, (3, 9)), (25, (0, 2)), (12, (3, 11)), (7, (4, 3)), (60, (3, 9))] {
        let mut t = Terminal::new();
        t.size.rows = 40;
        t.screen = terminal(40, COLS, 100);
        t.print("scrollback one\nscrollback two\n");
        let lines = ["Working on it 日本語日本語日本語 8s", "──────────────────────────────────────", "", "❯ some draft of a prompt", "footer"];
        t.show(&lines, Some(caret));
        // Wrap by hand what the terminal had.
        let mut wrapped = String::new();
        let mut cursor = (0, 0);
        let mut y = 0;
        let rows = ["scrollback one".to_string(), "scrollback two".to_string()].into_iter().chain(t.stage.shown.iter().map(Row::text));
        for (index, text) in rows.enumerate() {
            let row = Row::parse(&text, 200);
            if index == caret.0 + 2 {
                let place = row.place_at(caret.1, narrow);
                cursor = (y + place.0, place.1);
            }
            y += row.rows_at(narrow);
            wrapped.push_str(&text);
            wrapped.push_str("\r\n");
        }
        t.screen = terminal(40, narrow, 100);
        t.screen.process(format!("{wrapped}\x1b[{};{}H", cursor.0 + 1, cursor.1 + 1).as_bytes());
        t.size.cols = narrow;
        let bytes = t.stage.draw(Instant::now(), t.size);
        t.feed(bytes);
        let text = t.text();
        let above = Row::parse("scrollback one", 200).rows_at(narrow) * 2;
        assert_eq!(text[..above].concat().replace(' ', ""), "scrollbackonescrollbacktwo", "{narrow}: {text:#?}");
        let expected: Vec<String> = lines.iter().map(|l| Row::parse(l, narrow - 1).text()).collect();
        assert_eq!(text[above..], expected, "{narrow}");
    }
}

#[test]
fn text_without_a_newline_waits_for_the_rest_of_its_line() {
    let mut t = Terminal::new();
    t.show(&["prompt"], None);
    t.print("half");
    assert_eq!(t.text(), ["half"]);
    assert_eq!(t.show(&["prompt 2"], None), "");
    t.print(" done\n");
    assert_eq!(t.text(), ["half done", "prompt 2"]);
    let bytes = t.stage.retract(1, Instant::now(), t.size);
    t.feed(bytes);
    assert_eq!(t.text(), ["prompt 2"]);
    let bytes = t.stage.clear(t.size);
    t.feed(bytes);
    assert!(t.text().is_empty() && !t.screen.screen().hide_cursor());
}

#[test]
fn moving_lines_say_when_and_a_slow_terminal_gets_fewer_frames() {
    let mut stage = Stage::new();
    let size = Size { cols: 40, rows: 10 };
    let now = Instant::now();
    let step = Duration::from_millis(80);
    stage.set(Frame { lines: vec!["still".into(), Line::moving(move |at| (format!("{}", at.duration_since(now).as_millis()), Some(at + step)))], caret: None, anchor: 0 });
    stage.draw(now, size);
    assert_eq!(stage.due(), Some(now + step));
    let sent = stage.draw(now + step, size);
    assert!(sent.contains("80") && !sent.contains("still"));
    struct Stuck;
    impl Write for Stuck {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            std::thread::sleep(SLOW_WRITE);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    stage.send(&mut Stuck, "x");
    assert_eq!(stage.due(), Some(now + step + SLOW_FRAME));
    (0..QUICK_WRITES).for_each(|_| stage.send(&mut Vec::new(), "x"));
    assert_eq!(stage.due(), Some(now + step * 2));
    stage.set(Frame::of(vec!["still".into()]));
    stage.draw(now + step, size);
    assert_eq!(stage.due(), None, "nothing moves: no timer");
}

#[test]
fn a_picture_above_moves_until_something_is_printed() {
    let mut t = Terminal::new();
    t.print("╭────╮\n│    │\n│    │\n╰────╯\ntip\n");
    let start = Instant::now();
    let step = Duration::from_millis(50);
    let rows = |n: usize| vec![format!("{n}{n}"), "--".to_string()];
    let draw = move |at: Instant| (rows((at.duration_since(start).as_millis() / 50) as usize % 10), Some(at + step));
    t.stage.set_picture(Picture { up: 4, col: 2, draw: Arc::new(draw), rest: rows(0), shown: vec!["  ".into(), "  ".into()] });
    let frame = |text: &str| Frame { lines: vec!["rule".into(), text.into()], caret: Some((1, text.len())), anchor: 0 };
    t.stage.set(frame("❯ a"));
    for n in 0..3 {
        let bytes = t.stage.draw(start + step * n, t.size);
        t.feed(bytes);
        assert_eq!(t.text(), ["╭────╮", &format!("│ {n}{n} │"), "│ -- │", "╰────╯", "tip", "rule", "❯ a"]);
        assert_eq!(t.stage.due(), Some(start + step * n + step));
    }
    t.stage.set(frame("❯ ab"));
    t.print("out\n");
    assert_eq!(t.text(), ["╭────╮", "│ 00 │", "│ -- │", "╰────╯", "tip", "out", "rule", "❯ ab"]);
    assert_eq!(t.stage.due(), None);
}

#[test]
fn the_probe_leaves_the_screen_and_the_cursor_as_they_were() {
    let mut t = Terminal::new();
    t.show(&["", "one", "two"], Some((1, 2)));
    let before = (t.text(), t.screen.screen().cursor_position());
    let bytes = t.stage.probe();
    assert!(bytes.contains(crate::width::PROBE));
    t.feed(bytes);
    assert_eq!((t.text(), t.screen.screen().cursor_position()), before);
}
