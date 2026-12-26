//! What the person is told, and when a turn is over.
//!
//! The first complete answer ends the work: laid side by side, it was better
//! than what came out of checking it. While something is awaited a reply does
//! not end it. A watched program is ready, a command ended, a helper reports,
//! somebody writes: that belongs to the work, and what comes after it is the
//! answer. What else comes after an answer (a review or a hook the person
//! asked for) is said behind it, never in its place.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// The time work may go on after an answer that is there, measured by the
/// time the work before it took: a job of a minute must not wait ten.
#[derive(Clone, Copy, Debug)]
pub struct Checking {
    began: Instant,
    /// A quarter of the work; of a short job up to all of it, but not more
    /// than `least`, and always a third of that.
    share: Duration,
    /// Model calls since the maker was told that time is up.
    closing: Option<u8>,
    least: Duration,
}

/// Up to this much a short job may wait as long as it took.
pub const LEAST: Duration = Duration::from_secs(45);
/// Model calls to bring what was begun to an end.
const LAST_CALLS: u8 = 3;

/// What to do about an answer that waits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wait {
    GoesOn,
    /// Time is up: the maker is told, once.
    Told,
    /// And it did not come to an end: the answer goes out.
    Over,
}

impl Checking {
    pub fn new(work: Duration, least: Duration) -> Self {
        Checking { began: Instant::now(), share: (work / 4).max(work.min(least)).max(least / 3), closing: None, least }
    }

    /// Whether something more may begin.
    pub fn open(&self) -> bool {
        self.closing.is_none() && self.began.elapsed() < self.share
    }

    /// What is left for what goes on now. A command may always run a little,
    /// so that something begun can be brought to an end.
    pub fn left(&self) -> Duration {
        self.share.saturating_sub(self.began.elapsed()).max(self.least / 3)
    }

    /// Asked before each model call while an answer waits.
    pub fn wait(&mut self) -> Wait {
        let over = self.began.elapsed() >= self.share;
        match &mut self.closing {
            Some(calls) if *calls >= LAST_CALLS => Wait::Over,
            Some(calls) => {
                *calls += 1;
                Wait::GoesOn
            }
            None if !over => Wait::GoesOn,
            None => {
                self.closing = Some(1);
                Wait::Told
            }
        }
    }

}

/// Said when that time is over.
pub fn time_is_up() -> String {
    format!("{}\nThe time for this is over and the person is waiting. Start nothing new. If a file is half changed, bring it into a state that works. The person has your answer, and what you write now comes after it: say in a sentence or two what changed and what stays open. If you changed nothing, reply with only OK.\n</report_after_answer>", crate::agent::REPORT_OPEN)
}

/// The answer, when what came after it did not come to an end.
pub fn with_open_points(answer: &str, raised: &[String]) -> String {
    let mut out = answer.trim_end().to_string();
    if !raised.is_empty() {
        out.push_str(&format!("\n\nStill open: this was looked over once more, and there was no time to settle what came up. Files may have been changed a little for it.\n{}", raised.iter().take(3).map(|r| format!("- {r}")).collect::<Vec<_>>().join("\n")));
    }
    out
}

/// The reply that adds nothing to what was said.
pub fn stands(reply: &str) -> bool {
    reply.trim().trim_matches(|c: char| !c.is_alphanumeric()).eq_ignore_ascii_case("ok")
}

/// Files under `cwd` that were made or changed since `since`.
pub(crate) fn changed(cwd: &Path, since: SystemTime) -> Vec<PathBuf> {
    ignore::WalkBuilder::new(cwd).max_depth(Some(4)).build().flatten().take(5_000)
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()) && e.metadata().ok().and_then(|m| m.modified().ok()).is_some_and(|m| m >= since))
        .map(|e| e.into_path()).take(60).collect()
}

/// Files the answer names that lie only in the scratch folder: the person
/// does not look there, and it is emptied.
pub fn out_of_sight(cwd: &Path, scratch: &Path, answer: &str, since: SystemTime) -> Option<String> {
    let named = named(answer);
    let made = if named.is_empty() { Vec::new() } else { changed(scratch, since) };
    if made.is_empty() {
        return None;
    }
    let theirs: Vec<PathBuf> = ignore::WalkBuilder::new(cwd).max_depth(Some(6)).build().flatten().take(5_000).map(|e| e.into_path()).collect();
    let mut lost: Vec<&PathBuf> = named.into_iter().filter_map(|n| {
        let same = |p: &PathBuf| p.file_name().is_some_and(|f| f.to_string_lossy() == name_of(n));
        made.iter().find(|p| same(p)).filter(|_| !theirs.iter().any(same))
    }).collect();
    lost.sort();
    lost.dedup();
    let names: Vec<String> = lost.iter().take(4).map(|p| p.display().to_string()).collect();
    (!names.is_empty()).then(|| format!("{}\nNamed in your answer, but only in a scratch folder the person does not look into and that is emptied: {}. The person has your answer, and what you write now comes after it: put what is theirs into their folder and say in a sentence where it is.\n</report_after_answer>", crate::agent::REPORT_OPEN, names.join(", ")))
}

/// File names an answer mentions. Names that read as an address or a
/// library are left out.
fn named(text: &str) -> Vec<&str> {
    text.split(|c: char| c.is_whitespace() || "\"'`()[]{}<>,;:!?“”‘’«»".contains(c))
        .map(|w| w.trim_end_matches('.'))
        .filter(|w| {
            let Some((stem, ext)) = name_of(w).rsplit_once('.') else { return false };
            !w.contains("//") && !w.contains('*') && !w.contains('@') && !stem.is_empty() && !w.starts_with("www.") && (2..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) && ext.chars().any(|c| c.is_ascii_alphabetic())
                && !matches!(ext.to_ascii_lowercase().as_str(), "js" | "io" | "ai" | "com" | "net" | "org" | "dev" | "co" | "app" | "edu" | "gov" | "uk" | "de")
        }).collect()
}

fn name_of(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// Whether `after` is `before` given again: it says most of it.
fn again(before: &str, after: &str) -> bool {
    let (old, new) = (words(before), words(after));
    old.intersection(&new).count() * 10 >= old.len() * 6 && after.chars().count() * 2 >= before.chars().count()
}

/// Up to here a reply is a word in between: it runs, you will hear.
pub(crate) const A_WORD: usize = 160;

/// What the person was told while the work was not over yet.
#[derive(Clone, Debug)]
pub struct Said {
    pub text: String,
    at: SystemTime,
    /// It was an answer, and more work began after it.
    pub whole: bool,
}

impl Said {
    fn new(text: String, whole: bool) -> Option<Said> {
        (!text.trim().is_empty() && !stands(&text)).then(|| Said { text, at: SystemTime::now(), whole })
    }

    /// Said while something was still awaited.
    pub fn meanwhile(text: String) -> Option<Said> {
        Said::new(text, false)
    }

    /// Said as the answer. Whatever comes, it stays.
    pub fn answer(text: String) -> Option<Said> {
        Said::new(text, true)
    }

    fn stays(&self) -> bool {
        self.whole || self.text.chars().count() > A_WORD
    }

    /// What they have been told once this was said too. A word in between
    /// gives way; a report never does, unless it is given again: a short
    /// remark comes after it. `form`: whether the old and the new text have
    /// the form that was asked for (JSON of a schema).
    pub fn then(&self, after: &str, form: Option<(bool, bool)>) -> String {
        if let Some((old, new)) = form {
            return if new || !old { after.to_string() } else { self.text.clone() };
        }
        if after.trim().is_empty() || stands(after) {
            return self.text.clone();
        }
        if !self.stays() || again(&self.text, after) {
            return after.to_string();
        }
        format!("{}\n\n{}", self.text.trim_end(), after.trim_start())
    }

    /// For the model, when what it waited for is there.
    pub fn go_on(&self) -> String {
        let theirs = if self.stays() { "The person has your last message; what you write now comes after it, so do not say it again." } else { "What you write to the person then takes the place of your last message." };
        format!("{}\nWhat you were waiting for follows. It belongs to the work: do what it calls for, then tell the person what came of it. {theirs}\n</report_after_answer>", crate::agent::REPORT_OPEN)
    }

    /// When the work broke off after this was said.
    pub fn broken_off(&self, cwd: &Path, why: &str) -> String {
        format!("{}\n\n[Work went on after this and did not come to its end. {}{}]", self.text.trim_end(), self.changed(cwd), why.trim()).replace(" ]", "]")
    }

    /// The files that are newer than what was said about them.
    pub fn changed(&self, cwd: &Path) -> String {
        files_since(cwd, self.at).map(|files| format!("Changed since, so what is said above may not fit any more: {files}. ")).unwrap_or_default()
    }
}

/// The names of the files made or changed since then.
pub(crate) fn files_since(cwd: &Path, since: SystemTime) -> Option<String> {
    const NAMED: usize = 6;
    let files = changed(cwd, since);
    let names: Vec<String> = files.iter().take(NAMED).map(|p| p.strip_prefix(cwd).unwrap_or(p).display().to_string()).collect();
    let more = files.len().saturating_sub(NAMED);
    (!names.is_empty()).then(|| format!("{}{}", names.join(", "), if more > 0 { format!(" and {more} more") } else { String::new() }))
}

/// Said when a reply holds a call of a tool between its sentences: the model
/// wanted to go on.
pub fn call_not_run(tool: &str) -> String {
    format!("{}\nYour reply has a call of {tool} written out as text. Written that way nothing was run. To run it, make the call by itself, as the last thing in a reply, and wait for its result. If it was only an example, reply with only OK.\n</report_after_answer>", crate::agent::REPORT_OPEN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_left_in_the_scratch_folder_is_told() {
        let (cwd, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let since = SystemTime::now() - std::time::Duration::from_secs(5);
        std::fs::write(scratch.path().join("face_v3.png"), "x").unwrap();
        std::fs::write(scratch.path().join("try.py"), "x").unwrap();
        let told = |answer: &str| out_of_sight(cwd.path(), scratch.path(), answer, since);
        assert!(told("It is saved as `face_v3.png`.").unwrap().contains("face_v3.png. The person"));
        assert_eq!(told("There is nothing yet."), None);
        std::fs::write(cwd.path().join("face_v3.png"), "x").unwrap();
        assert_eq!(told("It is saved as `face_v3.png`."), None);
    }

    #[test]
    fn what_comes_after_news_is_the_answer_and_no_report_is_lost() {
        let report = "Six findings. Any order can be read by its number, and the template runs what is typed into it. The price of an order is taken from the browser, and nobody checks it at the till either.";
        let (waits, reports) = (Said::meanwhile("waiting for the server".into()).unwrap(), Said::meanwhile(report.into()).unwrap());
        assert_eq!(waits.then("the server is ready", None), "the server is ready");
        assert!(waits.go_on().contains("takes the place of your last message"));
        // Both, in order, unless the report is given again.
        assert_eq!(reports.then("Build done, no change.", None), format!("{report}\n\nBuild done, no change."));
        assert_eq!(reports.then(&report.replace("Six", "Five"), None), report.replace("Six", "Five"));
        assert_eq!((reports.then("OK", None).as_str(), reports.then(" ", None).as_str()), (report, report));
        assert!(reports.go_on().contains("comes after it"));
        assert_eq!(Said::answer("The total is 123.".into()).unwrap().then("The total is 456.", None), "The total is 456.");
        // An answer stays, however short it is.
        assert_eq!(Said::answer("Both say two.".into()).unwrap().then("c.txt says three now.", None), "Both say two.\n\nc.txt says three now.");
        // Of two JSON texts one goes out, never both.
        assert_eq!((reports.then("{}", Some((false, true))).as_str(), reports.then("x", Some((true, false))).as_str(), reports.then("x", Some((false, false))).as_str()), ("{}", report, "x"));
        assert!(stands(" OK.\n") && !stands("Okay, so the total is 5"));
        assert!(Said::meanwhile("OK".into()).is_none() && Said::answer("\n".into()).is_none());
    }

    #[test]
    fn what_was_said_names_the_files_that_are_newer() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("old.txt"), "1").unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let said = Said::answer("The song is 60 seconds long.".into()).unwrap();
        assert_eq!(said.broken_off(dir.path(), "Out of time."), "The song is 60 seconds long.\n\n[Work went on after this and did not come to its end. Out of time.]");
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(dir.path().join("song.wav"), "2").unwrap();
        let text = said.broken_off(dir.path(), "");
        assert!(text.ends_with("may not fit any more: song.wav.]"), "{text}");
    }

    #[test]
    fn what_comes_after_an_answer_is_measured_by_the_time_the_work_took() {
        let ago = |secs: u64| Instant::now().checked_sub(Duration::from_secs(secs)).unwrap();
        let secs = Duration::from_secs;
        let mut short = Checking::new(secs(81), LEAST);
        assert!(short.open() && short.left() <= LEAST && short.wait() == Wait::GoesOn);
        short.began = ago(45);
        // Told once, a few calls to end it, then the answer goes out.
        assert!(!short.open());
        assert_eq!([short.wait(), short.wait(), short.wait(), short.wait()], [Wait::Told, Wait::GoesOn, Wait::GoesOn, Wait::Over]);
        let long = Checking::new(secs(7_200), LEAST);
        assert!(long.left() > secs(29 * 60) && long.left() <= secs(30 * 60));
        assert_eq!(with_open_points("Done.\n", &[]), "Done.");
        assert!(with_open_points("Done.", &["Two servers can still collide.".into()]).ends_with("- Two servers can still collide."));
    }
}
