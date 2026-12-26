//! The versions of a piece of work in practice: one is held against the
//! other by somebody who does not know which is which, and one that brought
//! nothing is taken back.

use super::{line, Look};
use crate::judge::Made;
use crate::tools::ToolContext;
use chrono::{DateTime, Utc};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A copy to look at: at most this much and this many files.
const COPY: (u64, usize) = (64 << 20, 2_000);

fn folder(ctx: &ToolContext, name: &str) -> PathBuf {
    ctx.session_dir.join("practice").join(name)
}

/// The working folder as it is now, with what is opened in it.
fn copy(cwd: &Path, result: &Path, to: &Path) -> Option<(PathBuf, PathBuf)> {
    let _ = std::fs::remove_dir_all(to);
    let own = result.strip_prefix(cwd).ok();
    let mut files: Vec<(PathBuf, PathBuf)> = vec![(result.to_path_buf(), own.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(result.file_name().unwrap_or_default())))];
    if own.is_some() {
        for entry in ignore::WalkBuilder::new(cwd).build().flatten().filter(|e| e.file_type().is_some_and(|t| t.is_file()) && e.path() != result) {
            files.push((entry.path().to_path_buf(), entry.path().strip_prefix(cwd).ok()?.to_path_buf()));
            if files.len() > COPY.1 {
                return None;
            }
        }
    }
    let mut size = 0;
    for (from, rel) in &files {
        size += std::fs::metadata(from).ok()?.len();
        if size > COPY.0 {
            return None;
        }
        let there = to.join(rel);
        std::fs::create_dir_all(there.parent()?).ok()?;
        std::fs::copy(from, there).ok()?;
    }
    Some((to.to_path_buf(), to.join(&files[0].1)))
}

/// How a result is met: as a picture, as words, or by using it.
#[derive(Debug, PartialEq)]
enum Met {
    Seen,
    Read,
    Used,
}

fn met(file: &Path) -> Met {
    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "svg" => Met::Seen,
        "" | "txt" | "md" | "tex" | "rst" | "csv" => Met::Read,
        _ => Met::Used,
    }
}

/// Which of two versions serves the person better, by somebody who does not
/// know which is new.
async fn beside(ctx: &ToolContext, request: &str, old: &(PathBuf, PathBuf), new: &(PathBuf, PathBuf), turn: usize) -> (Look, String) {
    let of = |better: Option<bool>| match better {
        Some(true) => Look::Better,
        Some(false) => Look::Worse,
        None => Look::Even,
    };
    if met(&new.1) != Met::Used {
        let made = |v: &(PathBuf, PathBuf)| Made { file: Some(v.1.clone()), text: std::fs::read(&v.1).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default() };
        return (of(crate::judge::better(ctx, request, &made(old), &made(new)).await), String::new());
    }
    // Names say nothing about which is which, and neither does the order.
    let new_first = turn % 2 == 1;
    let place = |name: &str, v: &(PathBuf, PathBuf)| {
        let to = super::place(ctx).with_file_name("two").join(name);
        let _ = std::fs::remove_dir_all(&to);
        let _ = std::fs::create_dir_all(to.parent()?);
        let rel = v.1.strip_prefix(&v.0).ok()?.to_path_buf();
        copy(&v.0, &v.1, &to).map(|_| to.join(rel))
    };
    let (x, y) = if new_first { (new, old) } else { (old, new) };
    let (Some(x), Some(y)) = (place("x", x), place("y", y)) else { return (Look::Even, String::new()) };
    let call = json!({"subagent_type": "general-purpose", "description": "Use both versions", "prompt": format!(
        "Two people did this for somebody:\n\n{}\n\nX: {}\nY: {}\n\nUse each of them the way the person who asked will, from the first moment to the last: open it, play it, follow it, listen to it, read it at their size and pace, and do with it what it is for. Change nothing in either. What stops or spoils it there counts more than how it is made. Do not read how it was made before you have used both.\nEnd with JSON only: {{\"why\": \"the difference that matters most to them, and what in the weaker one causes it\", \"better\": \"X\", \"Y\" or \"none\"}}",
        request, x.display(), y.display()
    )});
    let report = crate::agent::run_subagent_boxed(ctx, &call).await.unwrap_or_default();
    let better = match crate::judge::choice_of(&report, "better", &['X', 'Y', 'n']) {
        Some('X') => Some(new_first),
        Some('Y') => Some(!new_first),
        _ => None,
    };
    let why = report.rsplit_once("\"why\"").and_then(|(_, r)| r.split_once('"')?.1.split("\", \"").next().map(|w| line(w.trim_end_matches(['"', '}', ' ', '\n']), 500))).unwrap_or_default();
    let why = if why.is_empty() { why } else { format!("{why} ({} is this try, {} the best until now)", if new_first { "X" } else { "Y" }, if new_first { "Y" } else { "X" }) };
    (of(better), why)
}

/// Number and look did not agree about a try: a second look decides.
pub(super) async fn decide(ctx: &ToolContext) {
    let open = {
        let state = ctx.state.practice.lock().unwrap();
        state.as_ref().and_then(|p| Some((p.job().request.clone(), p.best.as_ref()?.made.clone()?, p.rival.clone()?, p.job().tries.len())))
    };
    let Some((request, best, (i, version), n)) = open else { return };
    let won = match &version.made {
        Some(rival) => beside(ctx, &request, &best, rival, n).await.0 == Look::Better,
        None => false,
    };
    if let Some(p) = ctx.state.practice.lock().unwrap().as_mut() {
        p.rival = None;
        if let Some(t) = p.job_mut().tries.get_mut(i).filter(|_| won) {
            t.settled = true;
            p.best = Some(version);
            p.mark_good();
            p.save();
        }
    }
}

/// Look at the version there is now beside the best one, after what the
/// last look left open.
pub(super) async fn look(ctx: &ToolContext, score: f64, result: &Path) -> (Option<(PathBuf, PathBuf)>, Look, String) {
    let n = {
        let state = ctx.state.practice.lock().unwrap();
        state.as_ref().map_or(0, |p| p.job().tries.len()) + 1
    };
    let (cwd, from, to) = (ctx.cwd.clone(), result.to_path_buf(), folder(ctx, &format!("version-{n}")));
    let Some(made) = tokio::task::spawn_blocking(move || copy(&cwd, &from, &to)).await.ok().flatten() else { return (None, Look::None, String::new()) };
    let now = |ctx: &ToolContext| {
        let state = ctx.state.practice.lock().unwrap();
        let p = state.as_ref()?;
        let best = p.best.as_ref()?.made.clone()?;
        Some((p.job().request.clone(), best, p.job().best()?.1))
    };
    decide(ctx).await;
    let Some((request, best, number)) = now(ctx) else { return (Some(made), Look::None, String::new()) };
    let rose = ctx.state.practice.lock().unwrap().as_ref().is_some_and(|p| p.job().better(score, number));
    // Using both takes minutes: only for one that may be the best.
    if met(&made.1) == Met::Used && !rose {
        return (Some(made), Look::None, String::new());
    }
    let (look, why) = beside(ctx, &request, &best, &made, n).await;
    (Some(made), look, why)
}

/// Put the files this session changed since the best try back as they were
/// then: all of them or none, and only what nobody else touched. What is new
/// stays, and so does what only grew (notes, logs). The try itself is kept.
pub(super) fn take_back(ctx: &ToolContext, n: usize, best_at: DateTime<Utc>) -> Option<String> {
    let changes: Vec<_> = {
        let list = ctx.state.checkpoints.lock().unwrap();
        list.iter().filter(|c| DateTime::parse_from_rfc3339(&c.created_at).is_ok_and(|t| t.with_timezone(&Utc) > best_at)).cloned().collect()
    };
    // The oldest change since then knows what was there, the newest what
    // this session left.
    let mut files: BTreeMap<PathBuf, (Option<PathBuf>, Option<String>)> = BTreeMap::new();
    for c in changes.into_iter().filter(|c| c.path.starts_with(&ctx.cwd)) {
        files.entry(c.path).or_insert((c.backup.filter(|_| c.existed), None)).1 = c.after;
    }
    let show = |p: &Path| p.strip_prefix(&ctx.cwd).unwrap_or(p).display().to_string();
    let grew = |old: &Path, now: &Path| matches!((std::fs::read(old), std::fs::read(now)), (Ok(a), Ok(b)) if b.starts_with(&a));
    let back: Vec<(&PathBuf, &PathBuf)> = files.iter().filter_map(|(p, (old, _))| Some((p, old.as_ref()?))).filter(|(p, old)| !grew(old, p)).collect();
    if back.is_empty() {
        return None;
    }
    let foreign: Vec<String> = back.iter().filter(|(p, _)| files[*p].1.as_deref() != Some(crate::tools::fingerprint(p).as_str())).map(|(p, _)| show(p)).collect();
    if !foreign.is_empty() {
        return Some(format!("Not taken back: somebody or something else changed {} after you did. Start the next try from the best version yourself.", foreign.join(", ")));
    }
    let aside = folder(ctx, &format!("try-{n}"));
    // Everything is copied before anything is written.
    for (path, _) in &back {
        let to = aside.join(path.strip_prefix(&ctx.cwd).ok()?);
        if path.exists() && (std::fs::create_dir_all(to.parent()?).is_err() || std::fs::copy(path, &to).is_err()) {
            return Some("Not taken back: this try could not be kept aside first.".into());
        }
    }
    let mut done: Vec<String> = Vec::new();
    for (path, old) in back {
        if crate::tools::checkpoint_file(ctx, path).is_err() || std::fs::copy(old, path).is_err() {
            return Some(format!("Only partly taken back ({}): {} could not be written. This try is in {}.", done.join(", "), show(path), aside.display()));
        }
        ctx.state.mark_edited(path);
        // It has to be read again before it is changed.
        ctx.state.read_files.lock().unwrap().remove(path);
        done.push(show(path));
    }
    Some(format!("Taken back: {} as in the best try again, so read before you change. This try is in {}; to build on it, copy it back.", done.join(", "), aside.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::{apply_changes, FileChange};
    use crate::mock_server::{MockServer, Reply};
    use crate::tools::tests::test_context;
    use serde_json::Value;

    fn write(ctx: &ToolContext, name: &str, text: &str) {
        let path = ctx.cwd.join(name);
        let old = std::fs::read_to_string(&path).ok();
        apply_changes(ctx, &[FileChange { path, old, new: Some(text.into()) }]).unwrap();
    }

    async fn score(ctx: &ToolContext, tried: &str, printed: &str, result: Option<&str>) -> String {
        let mut input = json!({"tried": tried, "command": format!("printf '{printed}'")});
        if let Some(result) = result {
            input["result"] = json!(result);
        }
        let out = super::super::run(ctx, &input).await;
        assert!(!out.is_error, "{}", out.output);
        out.output
    }

    fn read(ctx: &ToolContext, name: &str) -> String {
        std::fs::read_to_string(ctx.cwd.join(name)).unwrap()
    }

    #[tokio::test]
    async fn a_worse_try_is_taken_back_and_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = test_context(dir.path());
        ctx.permissions.set_mode(crate::config::PermissionMode::BypassPermissions);
        ctx.config_dir = dir.path().join(".c");
        write(&ctx, "solver.py", "one");
        write(&ctx, "notes.txt", "a\n");
        score(&ctx, "first", "10", None).await;
        write(&ctx, "solver.py", "two");
        write(&ctx, "notes.txt", "a\nb\n");
        write(&ctx, "new.py", "new");
        let said = score(&ctx, "second", "8", None).await;
        assert!(said.contains("Taken back: solver.py as in the best try again"), "{said}");
        assert_eq!((read(&ctx, "solver.py").as_str(), read(&ctx, "notes.txt").as_str(), read(&ctx, "new.py").as_str()), ("one", "a\nb\n", "new"));
        assert_eq!(std::fs::read_to_string(folder(&ctx, "try-2").join("solver.py")).unwrap(), "two");

        // Better stays, and is what the next one goes back to.
        write(&ctx, "solver.py", "three");
        assert!(!score(&ctx, "third", "12", None).await.contains("aken back"));
        // Somebody else's change is not written over.
        write(&ctx, "solver.py", "four");
        std::fs::write(dir.path().join("solver.py"), "the person's").unwrap();
        assert!(score(&ctx, "fourth", "1", None).await.contains("Not taken back: somebody or something else changed solver.py"));
        assert_eq!(read(&ctx, "solver.py"), "the person's");
        // A measurement that does not run says nothing about the try.
        write(&ctx, "solver.py", "five");
        let out = super::super::run(&ctx, &json!({"tried": "fifth", "command": "exit 3"})).await;
        assert!(out.output.contains("no score") && read(&ctx, "solver.py") == "five", "{}", out.output);
    }

    #[tokio::test]
    async fn a_number_alone_does_not_make_it_better() {
        let dir = tempfile::tempdir().unwrap();
        // Who looks prefers the text that is true, whichever place it has.
        let server = MockServer::start(vec![Reply::Text("nobody asked this".into())]).await;
        *server.router.lock().unwrap() = Some(Box::new(|body: &Value| {
            let all = body["messages"].to_string();
            let y = all.find("<result_of_Y>").unwrap_or(0);
            let of = |word: &str| all.find(word).map(|at| if at < y { "X" } else { "Y" });
            Some(Reply::Text(match of("good").or(of("fair")) {
                Some(side) => format!("{{\"why\": \"it reads better\", \"better\": \"{side}\"}}"),
                None => "{\"why\": \"the same\", \"better\": \"Y\"}".into(),
            }))
        }));
        let mut ctx = test_context(dir.path());
        ctx.runtime = crate::tools::tests::test_runtime(dir.path(), &server.url, 100_000, 5);
        ctx.permissions.set_mode(crate::config::PermissionMode::BypassPermissions);
        ctx.config_dir = dir.path().join(".c");
        write(&ctx, "letter.md", "fair");
        score(&ctx, "first", "10", Some("letter.md")).await;
        write(&ctx, "letter.md", "words that please a counter");
        let said = score(&ctx, "stuffed", "20", Some("letter.md")).await;
        assert!(said.contains("does not count as better yet") && !said.contains("aken back"), "{said}");
        // The second look says the same, so the first is still the best, and
        // one that is better by both takes its place.
        write(&ctx, "letter.md", "good");
        let said = score(&ctx, "third", "11", Some("letter.md")).await;
        assert!(said.contains("The best so far; before it was 10 in try 1"), "{said}");
        // Neither the number nor the look: back to it.
        write(&ctx, "letter.md", "fair again");
        assert!(score(&ctx, "fourth", "9", Some("letter.md")).await.contains("Taken back: letter.md"));
        assert_eq!(read(&ctx, "letter.md"), "good");
    }

    #[test]
    fn what_is_opened_or_played_is_used_not_photographed() {
        assert_eq!(["a.png", "b.md", "game.html", "song.wav", "tool.py"].map(|f| met(Path::new(f))), [Met::Seen, Met::Read, Met::Used, Met::Used, Met::Used]);
    }
}
