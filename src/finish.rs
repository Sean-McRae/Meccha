//! How a mission ends on screen: the card that stays in the transcript, and
//! the one sweep of light over its trail when every goal was proven.

use crate::harness::Mission;
use crate::review::{self, Review};
use crate::theme;
use crate::trail::{Face, Happened, Moment, Stage};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const LABEL: usize = 11;

/// The rows of the card, already final:
///
/// ```text
///   ━━━━━━━━━━━━━━✓━━━━━━━━━━━━━━✓
///   Speed up the parser 2x · done in 3h 12m
///   ▂▃▅▇▅▃▂▁▁▂▅▇
///
///   Proven     2 of 2 goals, checked by a second agent
///   Changed    7 files · +412 −96 · 3 commits on meccha/perf
///   Decided    2 without you
///   Waiting    1 held for you
///   → /diff mission · /mission decisions · ctrl+g
/// ```
pub fn card(mission: &Mission, review: Option<&Review>, width: usize, color: bool) -> Vec<String> {
    let face = Face::of(mission, "", "");
    let mut out = head(&face, None, width, color);
    let (rows, next) = facts(mission, &face, review);
    if !rows.is_empty() {
        out.push(String::new());
    }
    for (label, text, hex) in rows {
        let room = width.saturating_sub(2 + LABEL).max(12);
        let text = theme::truncate_visible(&crate::attention::rows::visible(&text), room);
        out.push(format!("  {}{}", theme::pad_visible(&theme::paint_hex(theme::MUTED, label, color), LABEL), theme::paint_hex(hex, &text, color)));
    }
    if !next.is_empty() {
        let text = theme::truncate_visible(&next.join(" · "), width.saturating_sub(4));
        out.push(format!("  {} {}", theme::paint_hex(theme::BRAND, "→", color), theme::paint_hex(theme::MUTED, &text, color)));
    }
    out
}

/// The same for a program that draws it itself.
pub(crate) fn say(mission: &Mission, review: Option<&Review>) {
    use crate::live::page;
    let face = Face::of(mission, "", "");
    let (rows, next) = facts(mission, &face, review);
    page::heading(&face.goal, &how_it_ended(&face).0);
    page::facts(&rows.into_iter().map(|(label, text, _)| (label, text)).collect::<Vec<_>>());
    page::note(&next.join(" · "));
}

/// What a finished mission did, and the commands that go on from it.
fn facts(mission: &Mission, face: &Face, review: Option<&Review>) -> (Vec<(&'static str, String, &'static str)>, Vec<&'static str>) {
    let mut rows: Vec<(&'static str, String, &'static str)> = Vec::new();
    let mut next: Vec<&'static str> = Vec::new();
    if mission.status == "impossible" && !mission.outcome.trim().is_empty() {
        rows.push(("Why", mission.outcome.trim().to_string(), theme::TEXT));
    }
    if !face.goals.is_empty() {
        let mut text = format!("{} of {} goals", face.proven(), face.goals.len());
        if mission.autonomy.audits.last().is_some_and(|a| a.verdict == "met") {
            text.push_str(", checked by a second agent");
        }
        if let Some(checks) = review::report_line(&mission.outcome, "Checks re-run at the audit: ") {
            text.push_str(&format!(" · {} checks passed", checks.trim_end_matches(" passed").replace('/', " of ")));
        }
        rows.push(("Proven", text, theme::TEXT));
    }
    if let Some(review) = review.filter(|r| !r.files.is_empty()) {
        rows.push(("Changed", review::summary(review), theme::TEXT));
        next.push("/diff mission");
    }
    let decided = mission.ext.decisions.iter().filter(|d| d.overruled.is_empty()).count();
    if decided > 0 {
        rows.push(("Decided", format!("{decided} without you"), theme::TEXT));
        next.push("/mission decisions");
    }
    let held = mission.ext.pending_held();
    let asked = mission.ext.pending_questions().len();
    let waiting: Vec<String> = [(held.len(), "held for you"), (asked, if asked == 1 { "question for you" } else { "questions for you" })].iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{n} {what}")).collect();
    if !waiting.is_empty() {
        let mut text = waiting.join(" · ");
        if let [one] = held.as_slice() {
            text.push_str(&format!(": {}", one.summary.trim_matches('`')));
        }
        rows.push(("Waiting", text, theme::WARNING));
        next.push("ctrl+g");
    }
    if let Some(more) = review::report_line(&mission.outcome, "Next: ").map(str::to_string).or_else(|| review::next_step(&mission.outcome)) {
        rows.push(("Could do", more, theme::MUTED));
    }
    (rows, next)
}

/// `done in 2h`, and its color.
fn how_it_ended(face: &Face) -> (String, &'static str) {
    let took = crate::mission::short_duration(face.secs(chrono::Utc::now()));
    match face.stage {
        Stage::Done => (format!("done in {took}"), theme::SUCCESS),
        _ => (format!("stopped after {took}"), theme::WARNING),
    }
}

/// Trail, goal and how it ended, ribbon.
fn head(face: &Face, moment: Option<Moment>, width: usize, color: bool) -> Vec<String> {
    let inner = width.saturating_sub(4).clamp(4, 72);
    let mut out = Vec::new();
    let trail = face.trail(inner, moment, color);
    if !trail.is_empty() {
        out.push(format!("  {trail}"));
    }
    let (end, hex) = how_it_ended(face);
    let room = width.saturating_sub(2 + 3 + theme::str_width(&end)).max(8);
    let goal = theme::truncate_visible(&crate::attention::rows::visible(&face.goal), room);
    out.push(format!("  {} {} {}", theme::paint_bold(theme::TEXT, &goal, color), theme::paint_hex(theme::SUBTLE, "·", color), theme::paint_hex(hex, &end, color)));
    if !face.ribbon.is_empty() {
        out.push(format!("  {}", face.ribbon.line(inner, color)));
    }
    out
}

/// A finish nobody saw yet: it plays when they are back.
static UNSEEN: Mutex<Option<Face>> = Mutex::new(None);

/// The mission is done: play its finish now, or once the user is back.
pub fn celebrate(mission: &Mission, color: bool) {
    let face = Face::of(mission, "", "");
    if face.stage != Stage::Done || face.goals.is_empty() {
        return;
    }
    if crate::presence::local().attended() {
        play(&face, color);
    } else {
        *UNSEEN.lock().unwrap_or_else(|p| p.into_inner()) = Some(face);
    }
}

/// The user is back: the finish they missed.
pub fn play_missed(color: bool) {
    let face = UNSEEN.lock().unwrap_or_else(|p| p.into_inner()).take();
    if let Some(face) = face {
        play(&face, color);
    }
}

/// One sweep over the trail, in place, gone when it ends. A key ends it at
/// once and is still read by the composer after it.
fn play(face: &Face, color: bool) {
    if !color || !crate::motion::travels() || !crate::viewer::available() {
        return;
    }
    let _keys = crate::input::raw_keys();
    let start = Instant::now();
    loop {
        let ms = start.elapsed().as_millis() as u64;
        if ms >= Happened::Finished.lasts() {
            break;
        }
        let width = crate::input::screen_cols().saturating_sub(1).clamp(20, theme::MAX_CONTENT_WIDTH);
        let mut rows = vec![String::new()];
        rows.extend(head(face, Some(Moment { kind: Happened::Finished, ms }), width, color));
        if crate::input::set_live_region(rows) {
            crate::input::draw_bottom_line();
        }
        if crate::input::typed_within(Duration::from_millis(33)) {
            break;
        }
    }
    crate::input::clear_bottom_line();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mission(status: &str) -> Mission {
        let mut mission = Mission::new("Speed up the parser 2x\nmore detail");
        mission.status = status.into();
        mission.created_at = "2026-12-23T08:00:00Z".into();
        mission.updated_at = "2026-12-23T11:12:00Z".into();
        mission.criteria = vec![crate::harness::Criterion::new("fast"), crate::harness::Criterion::new("small")];
        mission.criteria[0].status = "done".into();
        mission.criteria[0].belief.kind = crate::evidence::BeliefKind::Observed;
        mission.criteria[0].belief.evidence = vec![crate::evidence::Evidence::File { path: "a.rs".into(), sha256: String::new() }];
        mission
    }

    #[test]
    fn the_card_says_what_was_proven_and_what_still_waits() {
        let mut m = mission("done");
        m.criteria.truncate(1);
        m.outcome = "Mission report · goal met\nChecks re-run at the audit: 4/4 passed\nWhat more effort would buy: \n- a SIMD lexer would buy about 30% more\n".into();
        m.autonomy.audits.push(crate::autonomy::audit::AuditRecord { verdict: "met".into(), ..Default::default() });
        m.ext.held.push(crate::mission::HeldAction { id: "h1".into(), summary: "`git push origin main`".into(), status: "pending".into(), ..Default::default() });
        for width in [40, 60, 100] {
            assert!(card(&m, None, width, false).iter().all(|r| theme::str_width(r) <= width));
        }
        let text = card(&m, None, 100, false).join("\n");
        assert!(text.contains("Speed up the parser 2x · done in 3h 12m"), "{text}");
        assert!(text.contains("Proven     1 of 1 goals, checked by a second agent · 4 of 4 checks passed"), "{text}");
        assert!(text.contains("Waiting    1 held for you: git push origin main"), "{text}");
        assert!(text.contains("Could do   a SIMD lexer") && text.ends_with("→ ctrl+g"), "{text}");
        assert!(!text.contains("Changed"), "nothing changed, no row: {text}");
    }

    #[test]
    fn a_stopped_mission_shows_where_it_ended() {
        let rows = card(&mission("stopped"), None, 40, false);
        assert!(rows[0].contains("✓╸") && rows[0].ends_with('◯'), "{rows:?}");
        assert!(rows[1].contains("stopped after 3h 12m"), "{rows:?}");
        assert!(rows.iter().any(|r| r.contains("1 of 2 goals")), "{rows:?}");
    }
}
