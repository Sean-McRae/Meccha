//! The bottom of the screen: the one owner of what stands there, idle and
//! while a turn runs, and of everything written above it.
//!
//! [`meccha_stage::Stage`] knows what is on screen and says which bytes
//! bring it up to date; this module owns the terminal around it: who may
//! write (a dialog, the full-screen viewer and Ctrl+Z take the screen away),
//! the window's size, and the one clock behind every motion. Text for the
//! scrollback goes through [`write_stdout`], which keeps the region below it.
//!
//! The region has three parts from top to bottom: what is going on (the
//! renderer's), the prompt ([`crate::composer`]) and the agent panel. Each
//! owner sets its own part whenever it changes.
//!
//! Lock order: the prompt, the parts, stdout, then the stage. A moving line
//! is asked for its cells with the last two held, so it only reads what it
//! was built with.

use meccha_stage::{Clock, Frame, Line, Picture, Size, Stage};
use std::io::{IsTerminal as _, Write as _};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

static STAGE: Mutex<Stage> = Mutex::new(Stage::new());
static CLOCK: Clock = Clock::new(tick);

static DIALOG_ACTIVE: AtomicBool = AtomicBool::new(false);
/// The agent panel opened the full-screen viewer mid-turn: like a dialog,
/// output is deferred and the region is not drawn until it closes.
static VIEWER_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Set while Meccha is stopped by Ctrl+Z.
static SUSPENDED: AtomicBool = AtomicBool::new(false);
static DEFERRED: Mutex<String> = Mutex::new(String::new());

/// Bumped by every write to scrollback, including text a dialog prints
/// directly. The renderer compares it to tell whether a line it printed is
/// still the last one in scrollback (and so can be repainted or retracted).
static SCROLLBACK_SEQ: AtomicU64 = AtomicU64::new(0);

/// See [`meccha_stage::stage::CLEAR_BELOW`].
pub const CLEAR_BELOW_SEQ: &str = meccha_stage::stage::CLEAR_BELOW;

fn stage() -> MutexGuard<'static, Stage> {
    STAGE.lock().unwrap_or_else(|p| p.into_inner())
}

// ── The window ──────────────────────────────────────────────────────────────

fn window() -> Option<(usize, usize)> {
    use meccha_sys::term::{size, Stream};
    [Stream::Out, Stream::Err, Stream::In].into_iter().find_map(|stream| size(stream).filter(|(_, rows)| *rows > 0))
}

/// A terminal that only takes lines (`TERM=dumb`), or none at all: nothing
/// is ever redrawn, and what is asked is asked in lines.
pub(crate) fn plain() -> bool {
    static PLAIN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PLAIN.get_or_init(|| crate::live::on() || !std::io::stdout().is_terminal() || std::env::var("TERM").is_ok_and(|term| term == "dumb"))
}

/// Terminal height in rows (24 when unknown).
pub fn terminal_height() -> usize {
    window().map_or(24, |(_, rows)| rows)
}

/// Terminal width in columns, asked of the kernel on every call: right after
/// a resize, a remembered width would move the cursor by the wrong number of
/// rows and strand old frames in scrollback.
pub fn screen_cols() -> usize {
    window().map_or_else(crate::theme::terminal_width, |(cols, _)| cols)
}

pub(crate) fn size() -> Size {
    Size { cols: screen_cols(), rows: terminal_height() }
}

/// Quiet to wait for after the window changed, so that dragging its edge
/// repaints once and not at every step. A terminal that wraps the region's
/// rows pushes the first of them into scrollback, where nothing can be taken
/// back, and undoes that by itself when the window grows again: as long as
/// nothing is written in between. Every repaint on the way leaves a copy
/// behind, so this outlasts the pauses of a hand.
const RESIZE_QUIET: Duration = Duration::from_millis(400);
static RESIZED: Mutex<Option<Instant>> = Mutex::new(None);

/// The window has a new size (`SIGWINCH`).
pub fn resized() {
    let at = Instant::now() + RESIZE_QUIET;
    *RESIZED.lock().unwrap_or_else(|p| p.into_inner()) = Some(at);
    CLOCK.wake(at);
}

fn resizing() -> Option<Instant> {
    *RESIZED.lock().unwrap_or_else(|p| p.into_inner())
}

/// The window changed a moment ago and may go on changing.
pub(crate) fn unsettled() -> bool {
    resizing().is_some_and(|at| at > Instant::now())
}

/// Write what waited for the window now: a dialog or the end of the program
/// comes next.
pub(crate) fn settle() {
    if RESIZED.lock().unwrap_or_else(|p| p.into_inner()).take().is_some() && !dialog_active() && !DEFERRED.lock().unwrap().is_empty() {
        flush_deferred_output();
    }
}

// ── Who has the screen ──────────────────────────────────────────────────────

/// True while a permission or question dialog, or the full-screen viewer,
/// owns the screen.
pub fn dialog_active() -> bool {
    DIALOG_ACTIVE.load(Ordering::SeqCst) || VIEWER_ACTIVE.load(Ordering::SeqCst) || SUSPENDED.load(Ordering::SeqCst)
}

pub fn set_viewer_active(active: bool) {
    VIEWER_ACTIVE.store(active, Ordering::SeqCst);
}

/// Mark a dialog as on screen. While set, `write_stdout` queues its text and
/// the region is not drawn; call `flush_deferred_output` after clearing.
pub fn set_dialog_active(active: bool) {
    DIALOG_ACTIVE.store(active, Ordering::SeqCst);
}

/// Ctrl+Z gives the screen away: the region is erased and `farewell`
/// written in its place. False when it already is.
pub(crate) fn hand_over(farewell: &str) -> bool {
    if SUSPENDED.swap(true, Ordering::SeqCst) {
        return false;
    }
    let mut out = std::io::stdout().lock();
    let mut stage = stage();
    let mut bytes = stage.erase(size());
    if !stage.is_fresh() {
        bytes.push_str("\r\n");
    }
    bytes.push_str(farewell);
    let _ = out.write_all(bytes.as_bytes());
    let _ = out.flush();
    true
}

/// `fg` gave it back.
pub(crate) fn take_back() {
    stage().set_fresh(true);
    SUSPENDED.store(false, Ordering::SeqCst);
    flush_deferred_output();
}

// ── Drawing ─────────────────────────────────────────────────────────────────

/// Start a turn's region on a fresh line. Call when the renderer starts;
/// the composer leaves the cursor at the start of a line.
pub fn begin_live_region() {
    stage().set_fresh(true);
}

/// While on, the region keeps its height, so the prompt stays on its row.
pub(crate) fn hold(on: bool) {
    stage().hold(on);
}

/// Let `picture`, in the text just printed, move until something else is.
pub(crate) fn set_picture(picture: Picture) {
    stage().set_picture(picture);
}

/// The prompt's rows.
#[derive(Clone, Default)]
pub(crate) struct Field {
    pub lines: Vec<Line>,
    /// Row (of `lines`) and column of the terminal's cursor.
    pub caret: Option<(usize, usize)>,
    /// The row that keeps its place while the rest grows and shrinks.
    pub anchor: usize,
}

struct Parts {
    above: Vec<Line>,
    field: Option<Field>,
    below: Vec<Line>,
}

static PARTS: Mutex<Parts> = Mutex::new(Parts { above: Vec::new(), field: None, below: Vec::new() });

/// Change a part and hand the stage the new frame.
fn change(f: impl FnOnce(&mut Parts)) {
    let mut parts = PARTS.lock().unwrap_or_else(|p| p.into_inner());
    f(&mut parts);
    let mut frame = Frame { lines: parts.above.clone(), caret: None, anchor: parts.above.len() };
    if let Some(field) = &parts.field {
        frame.caret = field.caret.map(|(row, col)| (row + parts.above.len(), col));
        frame.anchor += field.anchor;
        frame.lines.extend(field.lines.iter().cloned());
    }
    frame.lines.extend(parts.below.iter().cloned());
    stage().set(frame);
}

/// The rows above the prompt.
pub(crate) fn set_above(lines: Vec<Line>) {
    change(|parts| parts.above = lines);
}

pub(crate) fn set_field(field: Option<Field>) {
    change(|parts| parts.field = field);
}

/// The rows below the prompt.
pub(crate) fn set_below(lines: Vec<String>) {
    change(|parts| parts.below = lines.into_iter().map(Line::Still).collect());
}

/// Replace the rows above the prompt. Returns true: there may be something
/// to draw.
pub fn set_live_region(lines: Vec<String>) -> bool {
    set_above(lines.into_iter().map(Line::Still).collect());
    true
}

/// Store a single row above the prompt (or none).
pub fn set_bottom_line(line: Option<String>) -> bool {
    set_live_region(line.into_iter().collect())
}

/// Draw what changed in the region.
pub fn draw() {
    if plain() || dialog_active() || unsettled() {
        return;
    }
    let mut out = std::io::stdout().lock();
    let mut stage = stage();
    // Checked again under the locks: a dialog or Ctrl+Z may have taken the
    // screen while this thread waited for them.
    if dialog_active() || left() {
        return;
    }
    stage.set_canvas(&crate::theme::canvas());
    let bytes = stage.draw(Instant::now(), size());
    stage.send(&mut out, &bytes);
    if let Some(at) = stage.due() {
        CLOCK.wake(at);
    }
}

pub fn draw_bottom_line() {
    draw();
}

fn tick(now: Instant) -> Option<Instant> {
    if let Some(at) = resizing() {
        if at > now {
            return Some(at);
        }
        *RESIZED.lock().unwrap_or_else(|p| p.into_inner()) = None;
        // Rows are laid out for a width: who made them makes them again.
        crate::composer::redraw();
        if !dialog_active() {
            flush_deferred_output();
        }
    }
    draw();
    // `draw` has set the clock for the next frame.
    None
}

/// Write text to stdout above the region, keeping the region intact. While
/// a dialog is open or the window is being resized the text is queued
/// instead.
pub fn write_stdout(text: &str) {
    if text.is_empty() {
        return;
    }
    if crate::live::on() {
        return crate::live::print(text);
    }
    if dialog_active() || (!plain() && unsettled()) {
        DEFERRED.lock().unwrap().push_str(text);
        return;
    }
    let mut out = std::io::stdout().lock();
    if plain() || left() {
        SCROLLBACK_SEQ.fetch_add(1, Ordering::SeqCst);
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
        return;
    }
    let rendered = crate::theme::paint_canvas(text, true);
    let mut stage = stage();
    if dialog_active() {
        DEFERRED.lock().unwrap().push_str(text);
        return;
    }
    SCROLLBACK_SEQ.fetch_add(1, Ordering::SeqCst);
    let bytes = stage.print(&rendered, Instant::now(), size());
    stage.send(&mut out, &bytes);
    if let Some(at) = stage.due() {
        CLOCK.wake(at);
    }
}

/// Write output that was queued while a dialog was open, then redraw the
/// region below it.
pub fn flush_deferred_output() {
    let pending = std::mem::take(&mut *DEFERRED.lock().unwrap());
    if pending.is_empty() {
        draw();
    } else {
        write_stdout(&pending);
    }
}

/// Current scrollback sequence number (see [`note_scrollback_write`]).
pub fn scrollback_seq() -> u64 {
    SCROLLBACK_SEQ.load(Ordering::SeqCst)
}

/// Record that text was written to scrollback outside [`write_stdout`]
/// (dialogs printing their one-line outcome).
pub fn note_scrollback_write() {
    SCROLLBACK_SEQ.fetch_add(1, Ordering::SeqCst);
}

/// Erase the last `rows` rows of scrollback (directly above the region) and
/// redraw the region in their place. Used to take back a tool header that
/// was shown above a dialog once the dialog left nothing under it.
pub fn retract_rows(rows: usize) -> bool {
    if rows == 0 || plain() || dialog_active() {
        return false;
    }
    let mut out = std::io::stdout().lock();
    let mut stage = stage();
    if dialog_active() || !stage.is_fresh() {
        return false;
    }
    SCROLLBACK_SEQ.fetch_add(1, Ordering::SeqCst);
    let bytes = stage.retract(rows, Instant::now(), size());
    stage.send(&mut out, &bytes);
    true
}

/// Erase the region and forget what stood around the prompt. Dialogs call
/// this before they draw; the prompt comes back when they are done.
pub fn clear_bottom_line() {
    settle();
    {
        let mut parts = PARTS.lock().unwrap_or_else(|p| p.into_inner());
        parts.above.clear();
        parts.below.clear();
    }
    let mut out = std::io::stdout().lock();
    let mut stage = stage();
    let bytes = stage.clear(size());
    stage.send(&mut out, &bytes);
}

static LEFT: AtomicBool = AtomicBool::new(false);

/// The terminal was given back: nothing is drawn any more.
pub(crate) fn left() -> bool {
    LEFT.load(Ordering::SeqCst)
}

/// Erase the region on the way out of the program, whatever state it is in.
/// Never waits: the thread that holds it may be the one that broke.
/// It is final: what other threads and an unwinding stack still draw would
/// land on the shell's prompt, or on the message of a panic.
pub(crate) fn leave() -> String {
    LEFT.store(true, Ordering::SeqCst);
    match STAGE.try_lock() {
        Ok(mut stage) if !dialog_active() => stage.clear(size()),
        _ => String::new(),
    }
}

/// Ctrl+L: clear the screen (scrollback keeps everything) and draw the
/// region again at the top.
pub(crate) fn clear_screen() {
    if plain() || dialog_active() {
        return;
    }
    {
        let mut out = std::io::stdout().lock();
        let mut stage = stage();
        let bytes = stage.erase(size());
        stage.send(&mut out, &bytes);
        crate::theme::clear_screen(true);
        stage.set_fresh(true);
    }
    draw();
}

/// Ask the terminal where the cursor is (it answers on stdin with a
/// `CursorPos` key). Returns the region's geometry at that moment: the rows
/// the cursor stands below the region's first one, and for each of its rows
/// which of the rows below the prompt it shows, if any.
pub fn request_cursor_report() -> Option<(usize, Vec<Option<usize>>)> {
    if plain() || dialog_active() {
        return None;
    }
    let before = {
        let parts = PARTS.lock().unwrap_or_else(|p| p.into_inner());
        parts.above.len() + parts.field.as_ref().map_or(0, |f| f.lines.len())
    };
    let mut out = std::io::stdout().lock();
    let stage = stage();
    let (at, rows) = stage.cursor_place()?;
    let lines = (0..rows).map(|row| stage.line_at(row)?.checked_sub(before)).collect();
    let _ = out.write_all(b"\x1b[6n");
    let _ = out.flush();
    Some((at, lines))
}

/// Ask once how the terminal draws clusters. The answers come on stdin
/// among the keys: see [`probe_answered`].
pub(crate) fn probe_widths() {
    static ASKED: AtomicBool = AtomicBool::new(false);
    if plain() || dialog_active() || ASKED.swap(true, Ordering::SeqCst) {
        return;
    }
    let mut out = std::io::stdout().lock();
    let mut stage = stage();
    let bytes = stage.probe();
    if !bytes.is_empty() {
        *PROBED.lock().unwrap_or_else(|p| p.into_inner()) = Some((Instant::now(), Vec::new()));
        stage.send(&mut out, &bytes);
    }
}

/// When the probe went out, and the columns reported so far.
static PROBED: Mutex<Option<(Instant, Vec<usize>)>> = Mutex::new(None);

/// A cursor report came: is it one of the probe's? A terminal that never
/// answered is not waited for.
pub(crate) fn probe_answered(col: usize) -> bool {
    use meccha_stage::width::{answer, PROBE_ANSWERS};
    let mut probed = PROBED.lock().unwrap_or_else(|p| p.into_inner());
    let Some((asked, columns)) = probed.as_mut() else { return false };
    if asked.elapsed() > Duration::from_secs(3) {
        *probed = None;
        return false;
    }
    columns.push(col);
    if let Ok(columns) = <[usize; PROBE_ANSWERS]>::try_from(columns.as_slice()) {
        answer(columns);
        *probed = None;
    }
    true
}

pub(crate) fn write_stdout_raw(seq: &str) {
    if crate::live::on() {
        return;
    }
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}
