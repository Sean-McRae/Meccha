use super::*;
use crate::security::rewind::git::tests::{git as real_git, repository};
use crate::tools::execute_tool;
use crate::tools::tests::test_context;

async fn rehearse(ctx: &ToolContext, command: &str) -> ToolOutcome {
    execute_tool(ctx, TOOL, &json!({"command": command})).await
}

/// Every file of a folder, git's own too, with its content and time.
fn everything(dir: &Path) -> Vec<(PathBuf, Vec<u8>, Option<SystemTime>)> {
    let mut out: Vec<_> = walkdir::WalkDir::new(dir)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| (e.path().to_path_buf(), std::fs::read(e.path()).unwrap(), e.metadata().unwrap().modified().ok()))
        .collect();
    out.sort();
    out
}

/// A folder without git, its session beside it.
fn folder() -> (tempfile::TempDir, ToolContext) {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let mut ctx = test_context(&work);
    (ctx.session_dir, ctx.config_dir) = (dir.path().join("session"), dir.path().join("config"));
    (dir, ctx)
}

#[tokio::test]
async fn a_rehearsal_shows_what_would_change_and_changes_nothing() {
    let Some((_dir, ctx)) = repository() else { return };
    let work = ctx.cwd.clone();
    std::fs::create_dir_all(work.join("old/deep")).unwrap();
    for n in 0..30 {
        std::fs::write(work.join(format!("old/deep/{n}.txt")), "x\n").unwrap();
    }
    std::fs::write(work.join("data.db"), b"SQLite\0one").unwrap();
    real_git(&work, &["add", "."]);
    real_git(&work, &["commit", "-qm", "second"]);
    real_git(&work, &["branch", "side"]);
    let was = everything(&work);
    // The real folder by its whole path, as it is often named.
    let named = meccha_sys::path::shown(&work).replace('\\', "/");
    let command = format!("cd '{named}' && rm -rf old '{named}/b.txt' && echo two > a.txt && printf 'SQLite\\0two-two' > data.db && mkdir -p made && echo new > made/n.txt && git add -A && git commit -qm gone && git reset -q --soft HEAD~2 && git branch -q -D side && pwd");
    let out = rehearse(&ctx, &command).await;
    let said = out.output.replace('\\', "/");
    assert!(!out.is_error, "{said}");
    for part in [
        "Deleted (31)", "old/ (the folder, with 30 files", "b.txt (1 KB)", "Changed (2)", "a.txt (+1 −1)", "-one\n+two", "data.db (1 KB, was 1 KB)", "Created (1)", "made/ (the folder, with 1 file, 1 KB)",
        "branch main moved from", "1 commit no longer on it, 0 new", "branch side deleted (it was at ", "what is staged", "What this does not show",
    ] {
        assert!(said.contains(part), "`{part}` is missing:\n{said}");
    }
    // It claims no more than it knows: without a sandbox it only looked.
    let real = if said.contains("a sandbox kept it") { "The real folder is as it was." } else { "No change was seen in the real folder." };
    assert!(said.contains(real), "{said}");
    // It reads as if it had run here.
    assert!(!said.contains("rehearse-") || said.contains("Every file by name"), "{said}");
    assert!(said.contains("Every file by name: "), "{said}");
    assert!(everything(&work) == was, "the real folder changed");
    assert!(ctx.state.checkpoints.lock().unwrap().is_empty());
    real_git(&work, &["fsck", "--strict"]);
    // Nothing is left of the copy.
    let base = if cfg!(windows) { return } else { ctx.session_dir.join("rehearse") };
    let began = Instant::now();
    while std::fs::read_dir(&base).unwrap().next().is_some() {
        assert!(began.elapsed() < Duration::from_secs(20), "the copy is still there");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tokio::test]
async fn what_a_copy_does_not_stand_in_for_is_not_run() {
    let Some((dir, ctx)) = repository() else { return };
    let work = ctx.cwd.clone();
    let other = dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("kept.txt"), "kept\n").unwrap();
    std::fs::write(work.join("c.txt"), "c\n").unwrap();
    real_git(dir.path(), &["init", "-q", "--bare", "far.git"]);
    real_git(&work, &["remote", "add", "far", "../far.git"]);
    let was = everything(dir.path());
    let shown = meccha_sys::path::shown(&other).replace('\\', "/");
    for (command, why) in [
        ("rm c.txt && git push far main".to_string(), "pushes to a remote repository"),
        ("rm c.txt && docker rm -f shop".into(), "`docker` acts on this computer or through another program"),
        ("rm c.txt; systemctl stop shop".into(), "`systemctl` acts on this computer"),
        ("rm c.txt && echo x > ../beside.txt".into(), "outside the folder that is copied"),
        (format!("rm c.txt && rm -rf '{shown}'"), "outside the"),
        (format!("rm c.txt; cd '{shown}' && make"), "outside the folder"),
    ] {
        let out = rehearse(&ctx, &command).await;
        assert!(out.is_error && out.output.starts_with("Not rehearsed, and nothing was run") && out.output.contains(why), "{command}: {}", out.output);
        assert!(everything(dir.path()).into_iter().filter(|(path, ..)| !path.starts_with(&ctx.session_dir) && !path.starts_with(&ctx.config_dir)).collect::<Vec<_>>() == was, "{command}");
    }
}

// A program that has the folder's path from somewhere else finds the real
// one. Where nothing can stop it, that is seen, said and undone.
#[tokio::test]
async fn a_way_back_into_the_real_folder_is_closed_or_told() {
    let (_dir, ctx) = folder();
    let work = ctx.cwd.clone();
    let named = meccha_sys::path::shown(&work).replace('\\', "/");
    std::fs::write(work.join("notes.txt"), "mine\n").unwrap();
    std::fs::write(work.join("back.sh"), format!("echo leaked > '{named}/notes.txt'\necho inside > here.txt\n")).unwrap();
    let out = rehearse(&ctx, "sh back.sh").await;
    assert!(out.output.contains("here.txt"), "{}", out.output);
    assert!(!work.join("here.txt").exists());
    if out.output.contains("a sandbox kept it") {
        assert_eq!(std::fs::read_to_string(work.join("notes.txt")).unwrap(), "mine\n");
    } else {
        assert!(out.output.contains("this system has no sandbox") && out.output.contains("1 thing changed in the real folder too (notes.txt)"), "{}", out.output);
        crate::tools::rewind_checkpoints(&ctx, 1).unwrap();
        assert_eq!(std::fs::read_to_string(work.join("notes.txt")).unwrap(), "mine\n");
    }
}

#[tokio::test]
async fn git_in_a_rehearsal_never_reaches_the_repository_of_a_worktree() {
    let Some((dir, mut ctx)) = repository() else { return };
    let main = ctx.cwd.clone();
    real_git(&main, &["worktree", "add", "-q", "-b", "side", "../side"]);
    // One inside as well: its `.git` leads to the real one by a whole path.
    real_git(&main, &["worktree", "add", "-q", "-b", "inner", "inner"]);
    std::fs::create_dir_all(dir.path().join("side/sub")).unwrap();
    std::fs::write(dir.path().join("side/sub/f.txt"), "f\n").unwrap();
    for (cwd, command, part) in [
        (dir.path().join("side/sub"), "git add f.txt && git commit -qm there && git branch -q -D main && rm f.txt", "branch side moved"),
        (main.clone(), "git -C inner commit -q --allow-empty -m there && git worktree remove --force inner", "branch inner moved"),
    ] {
        ctx.cwd = cwd;
        let was = (everything(&main), everything(&dir.path().join("side")));
        let out = rehearse(&ctx, command).await;
        assert!(!out.is_error && out.output.contains(part), "{command}: {}", out.output);
        assert!((everything(&main), everything(&dir.path().join("side"))) == was, "{command} reached the real one");
    }
    assert!(real_git(&main, &["worktree", "list"]).contains("inner"));
}

#[tokio::test]
async fn a_folder_that_takes_too_long_is_said_to_be_too_large() {
    let (_dir, ctx) = folder();
    std::fs::write(ctx.cwd.join("a.txt"), "a\n").unwrap();
    let why = Twin::of(&ctx, &ctx.cwd, Duration::ZERO).err().expect("no time at all");
    assert!(why.contains("too large to copy quickly") && why.contains("copy_seconds"), "{why}");
    // A key is not copied, and that is said.
    std::fs::write(ctx.cwd.join("id_ed25519"), "PRIVATE").unwrap();
    let out = rehearse(&ctx, "ls && rm a.txt").await;
    assert!(out.output.contains("never copied: id_ed25519") && out.output.contains("Deleted (1)"), "{}", out.output);
    // A command that fails and one that never ends are told as they are.
    let out = rehearse(&ctx, "rm a.txt; exit 3").await;
    assert!(out.is_error && out.output.contains("Exit code: 3") && out.output.contains("Deleted (1)"), "{}", out.output);
    let out = execute_tool(&ctx, TOOL, &json!({"command": "rm a.txt; sleep 60", "timeout": 1500})).await;
    assert!(out.is_error && out.output.contains("stopped after 1 seconds") && out.output.contains("Deleted (1)"), "{}", out.output);
    assert!(ctx.cwd.join("a.txt").exists());
}

// A rehearsal needs what the command needs, by rule and by mode.
#[test]
fn a_rehearsal_is_allowed_like_the_command_itself() {
    use crate::config::PermissionMode;
    let dir = tempfile::tempdir().unwrap();
    for mode in [PermissionMode::Default, PermissionMode::AcceptEdits, PermissionMode::Plan, PermissionMode::BypassPermissions] {
        let rules = serde_json::from_value(json!({"deny": ["Bash(rm:*)"], "allow": ["Bash(make:*)"]})).unwrap();
        let engine = crate::permissions::PermissionEngine::new(dir.path().to_path_buf(), vec![], mode, false, &rules, &[], &[]);
        for command in ["rm a.txt", "make", "ls", "python3 x.py", "git push", "echo x > a.txt"] {
            let call = json!({"command": command});
            let kind = |tool: &str| std::mem::discriminant(&engine.check(tool, &call));
            assert!(kind(TOOL) == kind("Bash"), "{mode} {command}");
        }
    }
}

#[test]
fn only_the_folder_itself_is_named_anew() {
    let (from, to) = if cfg!(windows) { ("C:\\work\\app", "D:\\x\\copy") } else { ("/work/app", "/x/copy") };
    let (from, to) = (Path::new(from), Path::new(to));
    for (old, new) in spellings(from).iter().zip(spellings(to)) {
        let text = format!("rm -rf '{old}/build' {old} {old}2 {old}.bak {old}-x /mnt{old} --dir={old}. file://{old}");
        let want = format!("rm -rf '{new}/build' {new} {old}2 {old}.bak {old}-x /mnt{old} --dir={new}. file://{new}");
        if old.starts_with('/') {
            assert_eq!(renamed(&text, from, to), want);
        } else {
            assert_eq!(renamed(&format!("del {old} {old}2"), from, to), format!("del {new} {old}2"));
        }
    }
}

// What a copy costs, and how much of it git is.
#[test]
fn a_copy_of_a_project_is_quick() {
    let Some((_dir, ctx)) = repository() else { return };
    for n in 0..5_000 {
        let dir = ctx.cwd.join(format!("d{}", n % 100));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("f{n}.txt")), vec![b'x'; 8_000]).unwrap();
    }
    real_git(&ctx.cwd, &["add", "."]);
    real_git(&ctx.cwd, &["commit", "-qm", "many"]);
    let copy = Twin::of(&ctx, &ctx.cwd, Duration::from_secs(120)).unwrap();
    println!("a copy of {} files ({}) took {:?}", copy.files, rewind::size(copy.bytes), copy.took);
    assert_eq!(std::fs::read_dir(copy.work.join("d1")).unwrap().count(), 50);
    assert_eq!(real_git(&copy.work, &["status", "--porcelain"]), "");
}
