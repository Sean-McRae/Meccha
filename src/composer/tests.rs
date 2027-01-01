use super::*;

/// A prompt as a session opens it, with these earlier prompts.
fn composer(history: &[&str]) -> Composer {
    let mut composer = Composer::new();
    for text in history {
        composer.history.add(text);
    }
    composer
}

fn press(composer: &mut Composer, keys: &[Key]) {
    for key in keys {
        composer.key(key);
    }
}

fn write(composer: &mut Composer, text: &str) {
    press(composer, &text.chars().map(Key::Char).collect::<Vec<_>>());
}

fn rows(composer: &Composer, width: usize, height: usize) -> Vec<String> {
    let field = composer.field(width, height);
    let text = |line: &Line| match line {
        Line::Still(text) => text.clone(),
        Line::Moving(draw) => draw(Instant::now()).0,
    };
    field.lines.iter().map(|line| meccha_stage::clean::strip(&text(line))).collect()
}

fn sent(composer: &mut Composer) -> Vec<String> {
    let asked = composer.take_asked();
    asked.into_iter().map(|a| if let Asked::Send(text) = a { text } else { format!("{a:?}") }).collect()
}

#[test]
fn arrows_go_through_the_draft_then_the_history_and_back() {
    let mut c = composer(&["one", "two\nlines"]);
    press(&mut c, &[Key::Paste("ab\ncd".into())]);
    press(&mut c, &[Key::Up]);
    assert_eq!((c.editor.text.as_str(), c.editor.cursor), ("ab\ncd", 2));
    press(&mut c, &[Key::Up]);
    assert_eq!(c.editor.text, "two\nlines");
    press(&mut c, &[Key::Up, Key::Up]);
    assert_eq!(c.editor.text, "one");
    press(&mut c, &[Key::Down, Key::Down]);
    assert_eq!((c.editor.text.as_str(), c.editor.cursor), ("ab\ncd", 2), "the draft as it was");
    // An entry that is changed is a draft of its own: ↑ starts anew.
    press(&mut c, &[Key::Up, Key::Up, Key::Char('!'), Key::Down]);
    assert_eq!(c.editor.text, "one!");
}

#[test]
fn a_sent_paste_comes_back_whole_from_the_history() {
    let mut c = composer(&[]);
    let long: String = (0..30).map(|n| format!("line {n}\n")).collect();
    write(&mut c, "why ");
    press(&mut c, &[Key::Paste(long.clone()), Key::Enter]);
    let first = sent(&mut c).remove(0);
    press(&mut c, &[Key::Up]);
    assert_eq!(paste::shown(&c.editor.text), paste::shown(&first));
    assert_eq!(paste::expand(&c.editor.text).trim_end(), format!("why {}", long.trim_end()));
    // One unit: the arrows step over it, one Backspace takes it.
    press(&mut c, &[Key::Backspace]);
    assert_eq!(c.editor.text, "why ");
    press(&mut c, &[Key::Ctrl('_')]);
    assert!(paste::expand(&c.editor.text).contains("line 29"), "undo brings it back");
}

#[test]
fn search_finds_older_and_newer_prompts_and_esc_changes_nothing() {
    let mut c = composer(&["fix the parser", "add tests", "fix the lexer"]);
    write(&mut c, "draft");
    press(&mut c, &[Key::Ctrl('r')]);
    write(&mut c, "fix");
    assert!(rows(&c, 80, 24).iter().any(|r| r.contains("❯ fix the lexer")));
    press(&mut c, &[Key::Ctrl('r')]);
    assert!(rows(&c, 80, 24).iter().any(|r| r.contains("❯ fix the parser")));
    press(&mut c, &[Key::Esc]);
    assert_eq!(c.editor.text, "draft");
    // Tab takes the find for editing, Enter runs it.
    press(&mut c, &[Key::Ctrl('r')]);
    write(&mut c, "tests");
    press(&mut c, &[Key::Tab]);
    assert_eq!((sent(&mut c).len(), c.editor.text.as_str()), (0, "add tests"));
    press(&mut c, &[Key::Ctrl('r')]);
    write(&mut c, "nothing like it");
    press(&mut c, &[Key::Enter]);
    assert_eq!((sent(&mut c).len(), c.editor.text.as_str()), (0, "add tests"));
    press(&mut c, &[Key::Ctrl('r')]);
    write(&mut c, "parser");
    press(&mut c, &[Key::Enter]);
    assert_eq!(sent(&mut c), ["fix the parser"]);
}

#[test]
fn leaving_and_clearing_take_two_presses() {
    let mut c = composer(&[]);
    write(&mut c, "abc");
    press(&mut c, &[Key::Esc]);
    assert_eq!(c.editor.text, "abc");
    assert!(rows(&c, 80, 24).last().unwrap().contains("Press esc again to clear"));
    press(&mut c, &[Key::Esc]);
    assert_eq!(c.editor.text, "");
    press(&mut c, &[Key::Up]);
    assert_eq!(c.editor.text, "abc", "the draft is one ↑ away");
    press(&mut c, &[Key::Ctrl('c')]);
    assert_eq!(c.editor.text, "");
    press(&mut c, &[Key::Ctrl('c')]);
    assert!(sent(&mut c).is_empty());
    press(&mut c, &[Key::Ctrl('c')]);
    assert_eq!(c.take_asked(), [Asked::Exit]);
    // Any other key in between disarms it.
    press(&mut c, &[Key::Ctrl('c'), Key::Char('x'), Key::Backspace, Key::Ctrl('c')]);
    assert!(c.take_asked().is_empty());
    press(&mut c, &[Key::Ctrl('y')]);
    assert_eq!(c.editor.text, "abc", "ctrl+y brings a cleared draft back");
    press(&mut c, &[Key::Ctrl('u'), Key::Ctrl('d')]);
    assert_eq!(c.take_asked(), [Asked::Exit]);
}

#[test]
fn esc_ends_what_is_watched_between_turns_and_leaves_the_draft() {
    let mut c = composer(&[]);
    c.watched = true;
    press(&mut c, &[Key::Esc]);
    assert_eq!(c.take_asked(), [Asked::StopWatching]);
    c.watched = true;
    write(&mut c, "abc");
    press(&mut c, &[Key::Esc]);
    assert_eq!((c.take_asked(), c.editor.text.as_str()), (vec![Asked::StopWatching], "abc"));
    // Nothing is watched any more: it is for the draft again.
    press(&mut c, &[Key::Esc, Key::Esc]);
    assert!(c.take_asked().is_empty() && c.editor.text.is_empty());
}

#[test]
fn while_a_turn_runs_the_same_keys_stop_it_instead() {
    let mut c = composer(&["earlier"]);
    c.busy = true;
    write(&mut c, "abc");
    press(&mut c, &[Key::Ctrl('c')]);
    assert!(c.take_asked().is_empty());
    press(&mut c, &[Key::Ctrl('c')]);
    assert_eq!(c.take_asked(), [Asked::Stop]);
    press(&mut c, &[Key::Ctrl('d')]);
    assert!(c.take_asked().is_empty(), "ctrl+d never leaves a running turn");
    press(&mut c, &[Key::Up]);
    assert_eq!(c.editor.text, "earlier");
}

#[test]
fn a_backslash_or_ctrl_j_makes_a_line_and_enter_sends_it_all() {
    let mut c = composer(&[]);
    write(&mut c, "a\\");
    press(&mut c, &[Key::Enter, Key::Char('b'), Key::Ctrl('j'), Key::Char('c'), Key::AltEnter, Key::Char('d'), Key::Enter]);
    assert_eq!(sent(&mut c), ["a\nb\nc\nd"]);
    assert_eq!(c.editor.text, "");
}

#[test]
fn the_prompt_fits_any_window_and_keeps_the_cursor_in_view() {
    let mut c = composer(&[]);
    c.messages.push_back("check @app.py next".into());
    for (width, height) in [(100, 30), (60, 20), (30, 10)] {
        c.editor.set("words and more words ".repeat(40));
        let field = c.field(width, height);
        assert!(field.lines.len() <= height, "{width}x{height}: {}", field.lines.len());
        let (row, col) = field.caret.unwrap();
        assert!(row < field.lines.len() && col < width);
        for row in rows(&c, width, height) {
            assert!(theme::str_width(&row) <= width, "{width}: {row}");
        }
    }
    let queued = &rows(&c, 80, 24)[1];
    assert!(queued.starts_with("  1  check @app.py next") && queued.contains("with your next message"), "{queued}");
}

#[test]
fn ctrl_x_ctrl_e_asks_for_the_editor() {
    let mut c = composer(&[]);
    press(&mut c, &[Key::Ctrl('x'), Key::Ctrl('e')]);
    assert_eq!(c.take_asked(), [Asked::Edit]);
    write(&mut c, "ab");
    press(&mut c, &[Key::Ctrl('x'), Key::Char('c')]);
    assert_eq!(c.editor.text, "abc", "any other key is itself");
}
