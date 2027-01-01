//! Meccha's own terminals and the commands it runs in the background as the
//! pictures of a film. They have no window: what stands on them is drawn, in
//! their colors and with the cursor, as large as the film shows it. What their
//! own output keeps back is kept back here too.

use super::super::watch::Opens;
use crate::tools::{terminal, BackgroundTask};
use meccha_pixels::cells::{Cell, Cells};
use meccha_watch::stream::{Look, Views};
use std::io::{Read, Seek, SeekFrom};
use std::num::NonZeroU16;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Between two looks.
const APART: Duration = Duration::from_millis(66);
const GROUND: [u8; 3] = [30, 32, 38];
const INK: [u8; 3] = [221, 224, 228];
/// A command's output is shown in so many columns and rows.
const LINES: (u16, u16) = (110, 32);
/// Of what a command has put out already, so much of the end is read.
const END: u64 = 256 << 10;

/// What stands in the newest picture, and where: for the words of `close` and
/// of marks.
#[derive(Clone, Debug, Default)]
pub(super) struct Written {
    pub size: (u32, u32),
    cell: (u32, u32),
    rows: Vec<Vec<String>>,
}

pub(super) type Stands = Arc<Mutex<Written>>;

impl Written {
    /// Each line, and where each of these words stands last: x, y, width,
    /// height.
    pub fn words(&self, wanted: &[String]) -> Vec<(String, [i32; 4])> {
        let place = |row: usize, from: usize, until: usize| [from as i32 * self.cell.0 as i32, row as i32 * self.cell.1 as i32, (until - from) as i32 * self.cell.0 as i32, self.cell.1 as i32];
        let small = |text: &str| text.chars().flat_map(char::to_lowercase).collect::<Vec<char>>();
        // Every letter with the column it is in.
        let letters = |row: &[String]| row.iter().enumerate().flat_map(|(c, text)| if text.is_empty() { vec![(c, ' ')] } else { small(text).into_iter().map(|l| (c, l)).collect() }).collect::<Vec<_>>();
        let mut out = Vec::new();
        for asked in wanted {
            let (words, mut found) = (small(asked.trim()), None);
            for (r, row) in self.rows.iter().enumerate().filter(|_| !words.is_empty()) {
                let all = letters(row);
                found = all.windows(words.len()).rfind(|part| part.iter().map(|(_, l)| l).eq(&words)).map(|part| place(r, part[0].0, part[part.len() - 1].0 + 1)).or(found);
            }
            out.extend(found.map(|at| (asked.trim().to_string(), at)));
        }
        for (r, row) in self.rows.iter().enumerate() {
            let text: String = row.iter().map(|t| if t.is_empty() { " " } else { t.as_str() }).collect();
            let Some(from) = row.iter().position(|t| !t.trim().is_empty()) else { continue };
            let until = row.iter().rposition(|t| !t.trim().is_empty()).unwrap_or(from) + 1;
            out.push((text.trim().to_string(), place(r, from, until)));
        }
        out
    }
}

/// The colors a terminal has by number.
fn numbered(n: u8) -> [u8; 3] {
    const FIRST: [[u8; 3]; 16] = [
        [40, 43, 51], [224, 92, 92], [126, 196, 100], [222, 180, 90], [98, 156, 240], [198, 120, 221], [86, 190, 200], [200, 204, 212],
        [112, 118, 130], [255, 122, 122], [158, 225, 130], [245, 210, 120], [135, 186, 255], [222, 154, 242], [120, 220, 228], [250, 250, 252],
    ];
    match n {
        0..=15 => FIRST[usize::from(n)],
        16..=231 => [(n - 16) / 36, (n - 16) / 6 % 6, (n - 16) % 6].map(|v| if v == 0 { 0 } else { 55 + 40 * v }),
        232.. => [8 + 10 * (n - 232); 3],
    }
}

/// A screen with its rows as they may be shown: `hides` gives a text without
/// what is kept back. Of a line that is broken at the edge, all at once.
fn cells(screen: &vt100::Screen, hides: impl Fn(&str) -> String) -> Vec<Vec<Cell>> {
    let (rows, columns) = screen.size();
    let color = |c: vt100::Color, none: [u8; 3]| match c {
        vt100::Color::Default => none,
        vt100::Color::Idx(n) => numbered(n),
        vt100::Color::Rgb(r, g, b) => [r, g, b],
    };
    let mut out: Vec<Vec<Cell>> = (0..rows.get()).map(|r| (0..columns.get()).map(|c| {
        let Some(cell) = screen.cell(r, c) else { return Cell { text: String::new(), ink: INK, ground: GROUND, bold: false, underline: false, wide: false } };
        let (mut ink, mut ground) = (color(cell.fgcolor(), INK), color(cell.bgcolor(), GROUND));
        if cell.inverse() {
            (ink, ground) = (ground, ink);
        }
        if cell.dim() {
            ink = std::array::from_fn(|i| ((u16::from(ink[i]) * 3 + u16::from(ground[i]) * 2) / 5) as u8);
        }
        Cell { text: cell.contents().to_string(), ink, ground, bold: cell.bold(), underline: cell.underline(), wide: cell.is_wide() }
    }).collect()).collect();
    // Each line, and the cell each of its letters stands in.
    let mut lines: Vec<(String, Vec<(usize, usize)>)> = Vec::new();
    for (r, row) in out.iter().enumerate() {
        if r == 0 || !screen.row_wrapped(r as u16 - 1) {
            lines.push((String::new(), Vec::new()));
        }
        let Some((text, at)) = lines.last_mut() else { continue };
        for (c, cell) in row.iter().enumerate() {
            // The second half of a wide letter is none of its own.
            if c == 0 || !row[c - 1].wide {
                let letters = if cell.text.is_empty() { " " } else { cell.text.as_str() };
                text.push_str(letters);
                at.extend(letters.chars().map(|_| (r, c)));
            }
        }
    }
    let whole = lines.iter().map(|(text, _)| text.trim_end()).collect::<Vec<_>>().join("\n");
    let hidden = hides(&whole);
    if hidden == whole {
        return out;
    }
    for (text, at) in &lines {
        let text = text.trim_end();
        let (plain, shown): (Vec<char>, Vec<char>) = (text.chars().collect(), hides(text).chars().collect());
        if shown != plain {
            let same = plain.iter().zip(&shown).take_while(|(a, b)| a == b).count();
            let after = plain.iter().rev().zip(shown.iter().rev()).take_while(|(a, b)| a == b).count().min(plain.len() - same);
            for (r, c) in &at[same..plain.len() - after] {
                out[*r][*c].text = "•".into();
            }
        } else if !hidden.split('\n').any(|line| line == text) {
            // Only with the lines around it is it known as what is kept back.
            for (r, c) in &at[..plain.len()] {
                out[*r][*c].text = "•".into();
            }
        }
    }
    out
}

/// Where the newest of what is to be drawn comes from.
enum Comes {
    /// One of the agent's terminals; `None`: the one it works in.
    Terminal { owner: String, id: Option<String> },
    /// A command in the background, read as it puts something out.
    Command { task: Box<BackgroundTask>, read: u64, screen: Box<vt100::Parser> },
}

struct Shown {
    from: Comes,
    /// The size of the film.
    within: (u32, u32),
    drawn: Option<((usize, usize), Cells)>,
    /// What was drawn last: which, and how much it had put out by then.
    last: Option<(String, u64)>,
    stands: Stands,
    next: Instant,
}

/// What is there now: its cells, and where the cursor is if it is to be seen.
type There = (Vec<Vec<Cell>>, Option<(usize, usize)>);

fn there(screen: &vt100::Screen, hides: impl Fn(&str) -> String) -> There {
    let (row, column) = screen.cursor_position();
    (cells(screen, hides), (!screen.hide_cursor()).then_some((row.into(), column.into())))
}

impl Shown {
    /// The same as last time: `None`. An error: it is gone.
    fn newest(&mut self) -> Result<Option<There>, String> {
        let last = &self.last;
        let (which, new) = match &mut self.from {
            Comes::Terminal { owner, id } => {
                let id = id.clone().or_else(|| terminal::of_chat(owner).into_iter().next().map(|(id, _)| id)).ok_or("the terminal was ended")?;
                terminal::looked_at(&id, |screen, count, hides| {
                    let now = (id.clone(), count);
                    (last.as_ref() != Some(&now)).then(|| (now, there(screen, hides)))
                }).ok_or("the terminal was ended")?
            }
            Comes::Command { task, read, screen } => {
                let mut new = Vec::new();
                if let Ok(mut file) = std::fs::File::open(&task.output_path) {
                    let size = file.metadata().map_or(0, |m| m.len());
                    *read = (*read).max(size.saturating_sub(END)).min(size);
                    if size > *read && file.seek(SeekFrom::Start(*read)).is_ok() {
                        let _ = file.take(END).read_to_end(&mut new);
                    }
                }
                *read += new.len() as u64;
                // A file has no carriage that returns with a new line.
                for line in new.split_inclusive(|b| *b == b'\n') {
                    match line.strip_suffix(b"\n") {
                        Some(line) => {
                            screen.process(line);
                            screen.process(b"\r\n");
                        }
                        None => screen.process(line),
                    }
                }
                let now = (task.id.clone(), *read);
                (last.as_ref() != Some(&now)).then(|| (now, there(screen.screen(), |text| crate::security::redacted(text.to_string()))))
            }
        }.map_or((None, None), |(now, there)| (Some(now), Some(there)));
        self.last = which.or(self.last.take());
        Ok(new)
    }

    fn draws(&mut self, (rows, cursor): There) -> Result<image::RgbImage, String> {
        let size = (rows.first().map_or(0, Vec::len), rows.len());
        if self.drawn.as_ref().is_none_or(|(had, _)| *had != size) {
            self.drawn = Some((size, Cells::new(size, self.within)?));
        }
        let (_, cells) = self.drawn.as_mut().ok_or("nothing is there")?;
        let picture = cells.picture(&rows, GROUND, cursor);
        *super::lock(&self.stands) = Written { size: picture.dimensions(), cell: cells.cell(), rows: rows.into_iter().map(|row| row.into_iter().map(|cell| cell.text).collect()).collect() };
        Ok(picture)
    }
}

impl Views for Shown {
    fn next(&mut self) -> Look {
        std::thread::sleep(self.next.saturating_duration_since(Instant::now()));
        let now = Instant::now();
        self.next = now + APART;
        match self.newest() {
            Ok(None) => Look::Same(now),
            Ok(Some(there)) => match self.draws(there) {
                Ok(picture) => Look::New(now, picture),
                Err(why) => Look::Unseen(now, why),
            },
            Err(why) => Look::Gone(why),
        }
    }
}

fn opens(from: impl FnOnce() -> Comes + Send + 'static, within: (u32, u32)) -> (Opens, Stands) {
    let stands = Stands::default();
    let tells = stands.clone();
    (Box::new(move || Ok(Box::new(Shown { from: from(), within, drawn: None, last: None, stands: tells, next: Instant::now() }) as Box<dyn Views>)), stands)
}

/// A terminal of this chat; without an `id` always the one the agent works in.
pub(super) fn terminal(owner: &str, id: Option<String>, within: (u32, u32)) -> (Opens, Stands) {
    let owner = owner.to_string();
    opens(move || Comes::Terminal { owner, id }, within)
}

pub(super) fn command(task: BackgroundTask, within: (u32, u32)) -> (Opens, Stands) {
    opens(move || {
        let size = |n: u16| NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN);
        let mut screen = Box::new(vt100::Parser::new(size(LINES.1), size(LINES.0), 0));
        // What is to be read under it belongs to this.
        screen.process(format!("\x1b[1m$ {}\x1b[0m\r\n", task.command.replace('\n', "\r\n")).as_bytes());
        Comes::Command { task: Box::new(task), read: 0, screen }
    }, within)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(rows: u16, columns: u16, said: &str) -> vt100::Parser {
        let mut out = vt100::Parser::new(NonZeroU16::new(rows).unwrap(), NonZeroU16::new(columns).unwrap(), 0);
        out.process(said.as_bytes());
        out
    }

    fn row(cells: &[Vec<Cell>], n: usize) -> String {
        cells[n].iter().map(|c| if c.text.is_empty() { " " } else { c.text.as_str() }).collect::<String>().trim_end().to_string()
    }

    #[test]
    fn a_terminal_is_drawn_in_its_colors_and_what_its_output_keeps_back_is_not() {
        let said = "\x1b[31;1mred\x1b[0m \x1b[7mturned\x1b[0m \x1b[38;5;21mblue\x1b[0m\r\nk=hunter2secret end\r\nabcdefghijklmnophunter2secretz\r\n界x";
        let there = screen(6, 20, said);
        let hides = |text: &str| text.replace("hunter2secret", "[a password]");
        let all = cells(there.screen(), hides);
        assert_eq!((row(&all, 0).as_str(), all[0][0].ink, all[0][0].bold, all[0][0].ground), ("red turned blue", numbered(1), true, GROUND));
        assert_eq!((all[0][5].ink, all[0][5].ground, all[0][12].ink), (GROUND, INK, [0, 0, 255]));
        // What goes over the edge of the screen is found too, and the rest of
        // the line stays where it is.
        assert_eq!(row(&all, 1), "k=••••••••••••• end");
        assert_eq!((row(&all, 2), row(&all, 3)), ("abcdefghijklmnop••••".to_string(), "•••••••••z".to_string()));
        assert!(all[4][0].wide && all[4][0].text == "界" && all[4][1].text.is_empty() && all[4][2].text == "x");
        // Nothing to hide: every letter is where it was.
        assert_eq!(row(&cells(there.screen(), str::to_string), 1), "k=hunter2secret end");
        // What is known only as a whole, over several lines.
        let block = cells(screen(4, 20, "begin\r\none\r\ntwo\r\nend").screen(), |text| text.replace("one\ntwo", "[a key]"));
        assert_eq!([0, 1, 2, 3].map(|n| row(&block, n)), ["begin", "•••", "•••", "end"]);
        assert_eq!([numbered(16), numbered(231), numbered(232), numbered(255)], [[0; 3], [255; 3], [8; 3], [238; 3]]);
    }

    #[test]
    fn words_are_found_where_they_stand_last() {
        let all = cells(screen(4, 30, "$ make\r\nbuild: ok\r\ntests: 12 ok\r\n").screen(), str::to_string);
        let written = Written { size: (300, 80), cell: (10, 20), rows: all.into_iter().map(|r| r.into_iter().map(|c| c.text).collect()).collect() };
        let found = written.words(&["OK".into(), "12 ok".into(), "gone".into()]);
        assert_eq!(found[..2], [("OK".to_string(), [100, 40, 20, 20]), ("12 ok".to_string(), [70, 40, 50, 20])]);
        assert_eq!(found[2..], [("$ make".to_string(), [0, 0, 60, 20]), ("build: ok".to_string(), [0, 20, 90, 20]), ("tests: 12 ok".to_string(), [0, 40, 120, 20])]);
    }
}
