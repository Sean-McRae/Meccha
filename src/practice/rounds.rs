//! A round of practice works in a copy. The person's folder holds the last
//! version that was found better at every moment, so the work can be stopped
//! at any time, by them, by the clock or by a crash, with that in hand.
//!
//! What is under way stands in `<session>/practice/under-way.json` from the
//! first moment. Whoever ends the round, the round itself or the next turn
//! after a crash, does it by [`wind_up`]: the best scored version of the copy
//! goes into the folder, whole or not at all, what was left half done is put
//! aside as a patch, and the copy goes.

use super::{shown, versions, Practice};
use crate::memory::write_atomic;
use crate::tools::worktree::{self, Isolated};
use crate::tools::{AppState, ToolContext};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const FILE: &str = "under-way.json";
const SAID: &str = "cut-off.txt";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnderWay {
    pub round: u32,
    copy: Isolated,
    /// The person's folder.
    home: PathBuf,
    file: PathBuf,
    /// The version that stood there when the round began.
    stands: String,
    /// The best scored version of this round: its commit and what it is.
    good: Option<(String, String)>,
    began: std::time::SystemTime,
    /// What ran in the background before it; the rest ends with the round.
    #[serde(default)]
    running: Vec<String>,
}

/// What came of a round.
#[derive(Debug, Default, PartialEq)]
pub struct Ended {
    pub round: u32,
    /// The better version whose files are in the folder now.
    pub better: Option<String>,
    /// What stands in the folder.
    pub stands: String,
    /// Why a better version could not go into the folder.
    pub trouble: Option<String>,
    /// Files something else changed in the folder meanwhile.
    pub meanwhile: Vec<String>,
    /// Where the unfinished rest is, and which files it touched.
    pub half: Option<(PathBuf, Vec<String>)>,
}

impl Ended {
    /// In words, for the person and for the talk.
    pub fn said(&self, cut_off: bool) -> String {
        let mut out = match (&self.better, &self.trouble) {
            (Some(better), None) => format!("The folder holds {better}."),
            (Some(better), Some(why)) => format!("There is something better, {better}, but it is not in the folder: {why} The folder holds {}.", self.stands),
            _ => format!("The folder holds {}, as before.", self.stands),
        };
        if cut_off {
            out = format!("Round {} was cut off. {out}", self.round);
            match &self.half {
                Some((patch, files)) => out.push_str(&format!(" Under way was a change to {}; it is kept in {}.", files.join(", "), patch.display())),
                None => out.push_str(" Nothing else was under way."),
            }
        }
        if !self.meanwhile.is_empty() {
            out.push_str(&format!(" Changed in the folder meanwhile, by the person or by a program that writes to a fixed place: {}.", self.meanwhile.join(", ")));
        }
        out
    }
}

/// `text` with one folder in place of another, where it is named whole.
fn moved(text: &str, from: &Path, to: &Path) -> String {
    let (from, to) = (from.display().to_string(), to.display().to_string());
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(&from) {
        let after = &rest[at + from.len()..];
        let mut next = after.chars();
        let whole = match next.next() {
            Some('.') => !next.next().is_some_and(char::is_alphanumeric),
            Some(c) => !(c.is_alphanumeric() || matches!(c, '_' | '-')),
            None => true,
        };
        out.push_str(&rest[..at]);
        out.push_str(if whole { &to } else { &from });
        rest = after;
    }
    out + rest
}

impl UnderWay {
    /// Where the round works.
    pub fn place(&self) -> PathBuf {
        worktree::place(&self.copy)
    }

    /// As it is called in the person's folder. A copy may lie inside that
    /// folder, so its own name is looked for first.
    pub fn at_home(&self, text: &str) -> String {
        moved(text, &self.place(), &self.home)
    }

    pub fn in_copy(&self, text: &str) -> String {
        moved(&self.at_home(text), &self.home, &self.place())
    }

    fn save(&self) {
        if let Ok(text) = serde_json::to_string(self) {
            let _ = write_atomic(&self.file, &text);
        }
    }
}

fn dir(ctx: &ToolContext) -> PathBuf {
    ctx.session_dir.join("practice")
}

fn background(state: &AppState) -> Vec<String> {
    state.background.lock().unwrap().keys().cloned().collect()
}

/// Begin the round that [`super::finish`] called for: a copy of the folder
/// to work in, or in plain words why there can be none.
pub fn begin(ctx: &ToolContext) -> Result<ToolContext, String> {
    let (round, stands) = {
        let state = ctx.state.practice.lock().unwrap();
        let p = state.as_ref().ok_or("nothing is worked on")?;
        (p.rounds, p.version_text())
    };
    let _ = std::fs::create_dir_all(dir(ctx));
    let copy = worktree::copy_of(ctx, &format!("round {round}"))?;
    let inside = worktree::inside(ctx, &copy);
    let under = UnderWay { round, copy, home: ctx.cwd.clone(), file: dir(ctx).join(FILE), stands, good: None, began: std::time::SystemTime::now(), running: background(&ctx.state) };
    under.save();
    if let Some(p) = ctx.state.practice.lock().unwrap().as_mut() {
        p.copy = Some(under);
    }
    Ok(inside)
}

/// Whether the measurement also runs where the round works: a program may
/// need what is not in the copy, or be bound to its place.
pub async fn measures(inside: &ToolContext) -> Result<(), String> {
    let command = {
        let state = inside.state.practice.lock().unwrap();
        // Once: the next copies are made the same way.
        let Some(p) = state.as_ref().filter(|p| p.rounds <= 1) else { return Ok(()) };
        p.here(&p.job().command)
    };
    super::measure(inside, &command, &serde_json::Value::Null).await.map(|_| ())
}

/// The round's copy as it is at this try, so that it can be landed later.
pub(super) async fn commit(ctx: &ToolContext, result: Option<PathBuf>) -> Option<String> {
    let copy = ctx.state.practice.lock().unwrap().as_ref()?.copy.as_ref()?.copy.clone();
    tokio::task::spawn_blocking(move || worktree::keep_state(&copy, result.as_deref()).ok()).await.ok().flatten()
}

impl Practice {
    /// The best version in a few words.
    pub(super) fn version_text(&self) -> String {
        match self.job().best() {
            Some((i, s)) => format!("try {} ({}), {}", i + 1, self.job().tries[i].tried, shown(s)),
            None => "the work as it was".into(),
        }
    }

    /// The best version's commit is written down as what the round has.
    pub(super) fn mark_good(&mut self) {
        let text = self.version_text();
        let commit = self.best.as_ref().and_then(|b| b.commit.clone());
        if let (Some(under), Some(commit)) = (self.copy.as_mut(), commit) {
            under.good = Some((commit, text));
            under.save();
        }
    }

    /// `text` with the names of the folder that is worked in now, and with
    /// the ones the person knows.
    pub(super) fn here(&self, text: &str) -> String {
        self.copy.as_ref().map_or_else(|| text.to_string(), |c| c.in_copy(text))
    }

    pub(super) fn home(&self, text: &str) -> String {
        self.copy.as_ref().map_or_else(|| text.to_string(), |c| c.at_home(text))
    }
}

/// Why a file is not to be written now: it belongs to the person's folder
/// while a round works in its copy.
pub fn elsewhere(ctx: &ToolContext, path: &Path) -> Option<String> {
    let state = ctx.state.practice.lock().unwrap();
    let under = state.as_ref()?.copy.as_ref()?;
    let place = under.place();
    (ctx.cwd.starts_with(&place) && path.starts_with(&under.home) && !path.starts_with(&under.copy.path)).then(|| {
        format!("Refused: {} is in the person's folder, which keeps the last good version until this try is better. Write {} instead.", path.display(), place.join(path.strip_prefix(&under.home).unwrap_or(path)).display())
    })
}

/// End the round, if one is under way: here, or in a process that is gone.
pub fn wind_up(ctx: &ToolContext) -> Option<Ended> {
    let file = dir(ctx).join(FILE);
    let live = ctx.state.practice.lock().unwrap().as_mut().and_then(|p| p.copy.take());
    if let Some(under) = &live {
        for id in background(&ctx.state).iter().filter(|id| !under.running.contains(id)) {
            crate::tools::handle_task_stop(ctx, &serde_json::json!({"task_id": id}));
        }
    }
    let under = live.or_else(|| serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok())?;
    let mut ended = Ended { round: under.round, stands: under.stands.clone(), ..Default::default() };
    // Files of the copy itself, when it lies inside the folder, are not it.
    let changed = crate::witness::changed(&under.home, under.began);
    ended.meanwhile = changed.iter().filter(|p| !p.starts_with(&under.copy.path) && !p.starts_with(&ctx.session_dir))
        .map(|p| p.strip_prefix(&under.home).unwrap_or(p).display().to_string()).collect();
    // First what is unfinished: landing shows the good version in the copy.
    let patch = dir(ctx).join(format!("round-{}.patch", under.round));
    let from = under.good.as_ref().map(|g| g.0.as_str());
    ended.half = worktree::rest(&under.copy, from, &patch).map(|files| (patch, files));
    if let Some((commit, text)) = &under.good {
        ended.better = Some(text.clone());
        ended.trouble = worktree::land(ctx, &under.copy, commit).err();
    }
    match &mut ended.trouble {
        // It is the only place where the better version is.
        Some(why) => why.push_str(&format!(" It is kept as {}: Worktree(action=\"merge\", id=\"{0}\") puts it in.", under.copy.id)),
        None => worktree::let_go(&under.copy),
    }
    let _ = std::fs::remove_file(file);
    if ended.better.is_some() && ended.trouble.is_none() {
        keep_best(&ctx.state, &under.home);
    }
    Some(ended)
}

/// The files of the best version, for later sessions.
fn keep_best(state: &AppState, home: &Path) {
    let at = {
        let state = state.practice.lock().unwrap();
        state.as_ref().filter(|p| p.kept).map(|p| (p.kept_in(), p.extra.clone(), p.since))
    };
    if let Some((dir, extra, since)) = at {
        super::keep(&dir, home, &extra, since);
    }
}

/// Ends the round when nobody else does: the turn was stopped, and what it
/// waited for with it.
pub struct Guard {
    ctx: ToolContext,
    over: bool,
}

impl Guard {
    pub fn new(ctx: &ToolContext) -> Self {
        Guard { ctx: ctx.clone(), over: false }
    }

    pub fn over(mut self) {
        self.over = true;
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if self.over {
            return;
        }
        if let Some(ended) = wind_up(&self.ctx) {
            let said = ended.said(true);
            if let Some(tx) = &self.ctx.event_tx {
                let _ = tx.send(crate::agent::AgentEvent::Notice(said.clone()));
            }
            let _ = write_atomic(&dir(&self.ctx).join(SAID), &said);
        }
    }
}

/// What the next turn has to know about a round that was cut off: ended by
/// its guard, or still to be ended after a crash. The second is new to the
/// person too.
pub fn cut_off(ctx: &ToolContext) -> Option<(String, bool)> {
    let file = dir(ctx).join(SAID);
    if let Ok(said) = std::fs::read_to_string(&file) {
        let _ = std::fs::remove_file(file);
        return Some((said, false));
    }
    if !dir(ctx).join(FILE).is_file() {
        return None;
    }
    wind_up(ctx).map(|ended| (ended.said(true), true))
}

/// Number and look did not agree in this round: a second look decides before
/// its copy goes.
pub async fn decide(inside: &ToolContext) {
    versions::decide(inside).await;
}

#[cfg(test)]
mod tests {
    use super::super::{heard, run};
    use super::*;
    use crate::tools::tests::test_context;
    use serde_json::json;
    use std::process::Command;

    /// A folder with one scored version, and a round begun.
    async fn begun(dir: &Path, git: bool) -> (ToolContext, ToolContext) {
        let home = std::fs::canonicalize(dir).unwrap().join("work");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("solver.txt"), "10\n").unwrap();
        std::fs::write(home.join("other.txt"), "the person's\n").unwrap();
        if git {
            for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "x"]] {
                assert!(Command::new("git").args(args).current_dir(&home).status().unwrap().success());
            }
        }
        let mut ctx = test_context(&home);
        ctx.session_dir = dir.join("session");
        ctx.config_dir = dir.join("config");
        ctx.permissions.set_mode(crate::config::PermissionMode::BypassPermissions);
        heard(&ctx, &json!({"open": {"field": "Piles", "measure": "cards", "minutes": 60}}), "a large pile", "m");
        let command = format!("cat {}/solver.txt", home.display());
        assert!(!run(&ctx, &json!({"tried": "first", "command": command})).await.is_error);
        ctx.state.practice.lock().unwrap().as_mut().unwrap().rounds = 1;
        let inside = begin(&ctx).unwrap();
        assert!(inside.cwd != ctx.cwd && inside.cwd.join("solver.txt").is_file());
        (ctx, inside)
    }

    fn read(ctx: &ToolContext, name: &str) -> String {
        std::fs::read_to_string(ctx.cwd.join(name)).unwrap_or_default()
    }

    #[tokio::test]
    async fn the_folder_keeps_the_last_good_version_until_a_better_one_lands() {
        for git in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (ctx, inside) = begun(dir.path(), git).await;
            measures(&inside).await.unwrap();
            // Written by a program, not by a tool, and measured by the same
            // command though it names the person's folder.
            std::fs::write(inside.cwd.join("solver.txt"), "12\n").unwrap();
            std::fs::write(inside.cwd.join("new.txt"), "part of it\n").unwrap();
            let said = run(&inside, &json!({"tried": "second"})).await.output;
            assert!(said.contains("Try 2: 12") && said.contains("best so far"), "{said}");
            assert_eq!((read(&ctx, "solver.txt").as_str(), read(&ctx, "new.txt").as_str()), ("10\n", ""), "nothing lands during a round");
            // What comes after it was never scored.
            std::fs::write(inside.cwd.join("solver.txt"), "half a thought\n").unwrap();
            let ended = wind_up(&ctx).unwrap();
            assert_eq!((read(&ctx, "solver.txt").as_str(), read(&ctx, "new.txt").as_str()), ("12\n", "part of it\n"));
            assert_eq!(ended.better.as_deref(), Some("try 2 (second), 12"));
            let (patch, files) = ended.half.clone().unwrap();
            assert!(files == ["solver.txt"] && std::fs::read_to_string(patch).unwrap().contains("half a thought"), "{ended:?}");
            assert!(!inside.cwd.exists() && !ctx.session_dir.join("practice").join(FILE).exists());
            assert!(ctx.state.checkpoints.lock().unwrap().iter().any(|c| c.path.ends_with("solver.txt")), "it can be undone like any edit");
            let state = ctx.state.practice.lock().unwrap();
            let p = state.as_ref().unwrap();
            assert!(!p.job().command.contains("wt-"), "{}", p.job().command);
            assert_eq!(std::fs::read_to_string(p.kept_in().join("solver.txt")).unwrap(), "12\n");
        }
    }

    #[tokio::test]
    async fn a_round_that_was_killed_is_ended_by_the_next_turn() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, inside) = begun(dir.path(), true).await;
        // Another process knows nothing but what is on disk.
        let after = |ctx: &ToolContext| {
            let mut next = test_context(&ctx.cwd);
            next.session_dir = ctx.session_dir.clone();
            next
        };
        std::fs::write(inside.cwd.join("solver.txt"), "half\n").unwrap();
        let (said, news) = cut_off(&after(&ctx)).unwrap();
        assert!(news && said.contains("Round 1 was cut off. The folder holds try 1 (first), 10, as before. Under way was a change to solver.txt"), "{said}");
        assert_eq!(read(&ctx, "solver.txt"), "10\n");
        assert!(cut_off(&after(&ctx)).is_none(), "said once");

        // With something better in it, that is not lost.
        ctx.state.practice.lock().unwrap().as_mut().unwrap().copy = None;
        let inside = begin(&ctx).unwrap();
        std::fs::write(inside.cwd.join("solver.txt"), "15\n").unwrap();
        std::fs::write(inside.cwd.join("new.txt"), "x\n").unwrap();
        run(&inside, &json!({"tried": "third"})).await;
        // The end came while it was landing: one file was in already.
        std::fs::write(ctx.cwd.join("new.txt"), "x\n").unwrap();
        let (said, _) = cut_off(&after(&ctx)).unwrap();
        assert!(said.contains("The folder holds try 2 (third), 15. Nothing else was under way."), "{said}");
        assert_eq!(read(&ctx, "solver.txt"), "15\n");
    }

    #[tokio::test]
    async fn what_the_person_changed_meanwhile_is_not_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, inside) = begun(dir.path(), false).await;
        std::fs::write(inside.cwd.join("solver.txt"), "12\n").unwrap();
        std::fs::write(inside.cwd.join("new.txt"), "x\n").unwrap();
        run(&inside, &json!({"tried": "second"})).await;
        std::fs::write(ctx.cwd.join("solver.txt"), "my own\n").unwrap();
        let ended = wind_up(&ctx).unwrap();
        assert_eq!((read(&ctx, "solver.txt").as_str(), read(&ctx, "new.txt").as_str()), ("my own\n", ""), "all or nothing");
        let said = ended.said(false);
        assert!(said.contains("not in the folder") && said.contains("solver.txt") && said.contains("Worktree(action=\"merge\"") && inside.cwd.exists(), "{said}");
    }

    #[tokio::test]
    async fn a_measurement_bound_to_its_place_is_said_not_guessed() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, inside) = begun(dir.path(), true).await;
        ctx.state.practice.lock().unwrap().as_mut().unwrap().job_mut().command = "test -d .git && echo 5".into();
        assert!(measures(&inside).await.is_err(), "a copy's .git is a file");
        // An edit that names the person's folder is sent to the copy.
        let refused = elsewhere(&inside, &ctx.cwd.join("solver.txt")).unwrap();
        assert!(refused.contains(&inside.cwd.join("solver.txt").display().to_string()), "{refused}");
        assert!(elsewhere(&inside, &inside.cwd.join("solver.txt")).is_none() && elsewhere(&ctx, &ctx.cwd.join("solver.txt")).is_none());
        drop(Guard::new(&ctx));
        assert!(!inside.cwd.exists() && cut_off(&ctx).is_some_and(|(said, news)| !news && said.contains("was cut off")));
    }

    #[test]
    fn a_folder_is_only_renamed_where_it_is_named_whole() {
        let to = |text: &str| moved(text, Path::new("/w/a"), Path::new("/c"));
        assert_eq!(to("cd /w/a && /w/a/x /w/ab /w/a-b /w/a.b in /w/a."), "cd /c && /c/x /w/ab /w/a-b /w/a.b in /c.");
    }
}
