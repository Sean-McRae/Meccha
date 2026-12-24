use super::*;
use crate::voice::script::{Script, Step};
use crate::voice::{ErrorKind, Transcript, Word};

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Run until `done` says so, and return how it ended.
fn play(slot: &mut Option<Dictation>, editor: &mut LineEditor, mut done: impl FnMut(&Dictation) -> bool) -> Option<Ended> {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(20) {
        if let Some(ended) = tick(slot, editor) {
            return Some(ended);
        }
        if slot.as_ref().is_some_and(&mut done) {
            return None;
        }
        std::thread::sleep(ms(2));
    }
    panic!("the dictation neither got there nor ended");
}

fn typed(text: &str) -> LineEditor {
    let mut editor = LineEditor::multiline();
    editor.set(text.to_string());
    editor
}

fn speaking(script: Script) -> Option<Dictation> {
    Some(Dictation::scripted(script))
}

fn said(text: &str) -> impl FnMut(&Dictation) -> bool + '_ {
    move |d| d.live.text() == text
}

#[test]
fn words_land_at_the_cursor_as_ordinary_text() {
    let mut editor = typed("please  now");
    editor.cursor = 7;
    let mut slot = speaking(Script::saying("fix the parser").at_speed(20.0));
    play(&mut slot, &mut editor, said("fix the parser"));
    assert_eq!(editor.text, "please  now", "nothing is written before it is settled");
    let shown = slot.as_ref().unwrap().shown(&editor);
    assert_eq!(shown.text, "please fix the parser now");
    assert_eq!(feed(&mut slot, &Key::Enter, &mut editor), Fed::Used, "enter finishes and does not send");
    let ended = play(&mut slot, &mut editor, |_| false).unwrap();
    assert_eq!(ended, Ended::default());
    assert!(slot.is_none());
    assert_eq!((editor.text.as_str(), editor.cursor), ("please fix the parser now", 21));
}

#[test]
fn settled_words_are_plain_and_changing_ones_marked() {
    let editor = typed("");
    let mut d = Dictation::scripted(Script::saying(""));
    d.live = LiveText { settled: " Fix the".into(), changing: " parcel an".into() };
    let shown = d.shown(&editor);
    assert_eq!(shown.text, "Fix the parcel an");
    assert_eq!(shown.marks, [(7..17, Look::Changing)]);
    assert_eq!(shown.cursor, 17);
}

#[test]
fn typing_finishes_and_goes_after_the_words() {
    let mut editor = typed("");
    let mut slot = speaking(Script::saying("fix the parser").at_speed(20.0));
    play(&mut slot, &mut editor, said("fix the parser"));
    for key in [Key::Char(' '), Key::Char('n'), Key::Char('o'), Key::Backspace] {
        assert_eq!(feed(&mut slot, &key, &mut editor), Fed::Used);
    }
    assert_eq!(slot.as_ref().unwrap().shown(&editor).text, "fix the parser n", "keys show at once");
    let ended = play(&mut slot, &mut editor, |_| false).unwrap();
    assert_eq!(editor.text, "fix the parser");
    assert_eq!(ended.keys, [Key::Char(' '), Key::Char('n'), Key::Char('o'), Key::Backspace]);
}

#[test]
fn a_dialog_waits_until_the_words_are_sent_or_left_alone() {
    let now = Instant::now();
    let until = Some(now + time_to_review("keep the old one"));
    assert!(until.unwrap() >= now + Duration::from_secs(4), "time to read it");
    assert!(time_to_review(&"word ".repeat(500)) <= Duration::from_secs(20));
    for key in [Key::Enter, Key::Esc, Key::Ctrl('c')] {
        assert_eq!(review_after(until, &key, now), None, "{key:?}");
    }
    let late = now + Duration::from_millis(3900);
    assert_eq!(review_after(until, &Key::Left, late), Some(late + Duration::from_secs(3)), "still at it");
    assert_eq!(review_after(until, &Key::Left, now + Duration::from_secs(9)), None, "over");
    assert_eq!(review_after(None, &Key::Left, now), None);
}

#[test]
fn a_word_typed_or_pasted_while_speaking_does_not_run_into_the_last_one() {
    for (key, text) in [(Key::Char('n'), "fix it "), (Key::Paste("now".into()), "fix it "), (Key::Char('.'), "fix it"), (Key::Backspace, "fix it")] {
        let mut editor = typed("");
        land(Landing { keys: vec![key], ..heard(&[("fix", 0.9), ("it", 0.9)]) }, &mut editor, false);
        assert_eq!(editor.text, text);
    }
}

#[test]
fn typing_before_anything_was_said_just_types() {
    let mut editor = typed("a");
    let mut slot = speaking(Script::saying(""));
    let fed = feed(&mut slot, &Key::Char('b'), &mut editor);
    assert_eq!(fed, Fed::Ended(Ended { keys: vec![Key::Char('b')], send: false }));
    assert!(slot.is_none());
    assert_eq!(editor.text, "a");
}

#[test]
fn escape_cancels_only_the_dictation_and_keeps_its_words_for_ctrl_y() {
    for key in [Key::Esc, Key::Ctrl('c')] {
        let mut editor = typed("typed");
        let mut slot = speaking(Script::saying("fix the parser").at_speed(20.0));
        play(&mut slot, &mut editor, said("fix the parser"));
        assert!(matches!(feed(&mut slot, &key, &mut editor), Fed::Ended(_)));
        assert_eq!(editor.text, "typed");
        let _ = editor.apply(&Key::Ctrl('y'));
        assert_eq!(editor.text, "typed fix the parser");
    }
}

#[test]
fn a_failure_keeps_what_was_recognized_and_says_what_to_do() {
    let mut script = Script::saying("fix the parser").at_speed(20.0);
    script.steps.push(Step::Fail(VoiceError::new(ErrorKind::MicrophoneGone, "The microphone was unplugged", "Plug it in")));
    let mut d = Dictation::scripted(script);
    let landing = loop {
        if let Some(landing) = d.tick(Instant::now()) {
            break landing;
        }
        std::thread::sleep(ms(2));
    };
    assert_eq!(landing.words, "fix the parser");
    assert!(!landing.finished, "never sent by itself");
    let note = landing.note.unwrap();
    assert!(note.text.contains("unplugged") && note.text.contains("Plug it in"), "{}", note.text);
}

#[test]
fn an_empty_last_pass_keeps_the_live_words() {
    let mut d = Dictation::scripted(Script::saying(""));
    d.live = LiveText { settled: "fix the".into(), changing: " parser".into() };
    let landing = d.landed(Transcript { text: String::new(), words: Vec::new(), recorded: Duration::ZERO });
    assert_eq!(landing.words, "fix the parser");
    assert_eq!(landing.note, None);
    d.live = LiveText::default();
    let landing = d.landed(Transcript { text: " ".into(), words: Vec::new(), recorded: Duration::ZERO });
    assert!(landing.note.unwrap().text.starts_with("Heard nothing"));
}

fn heard(words: &[(&str, f32)]) -> Landing {
    let mut d = Dictation::scripted(Script::saying(""));
    d.landed(Transcript {
        text: words.iter().map(|w| w.0).collect::<Vec<_>>().join(" "),
        words: words.iter().map(|w| Word { text: w.0.into(), confidence: Some(w.1) }).collect(),
        recorded: Duration::ZERO,
    })
}

#[test]
fn words_in_doubt_are_marked_and_quick_to_replace() {
    let mut editor = typed("please");
    land(heard(&[("fix", 0.9), ("the", 0.9), ("parcel.", 0.2)]), &mut editor, false);
    assert_eq!(editor.text, "please fix the parcel.");
    assert_eq!(Shown::of(&editor).marks, [(15..21, Look::Doubt)]);
    editor.next_doubt();
    assert_eq!(Shown::of(&editor).marks, [(15..21, Look::Picked)]);
    for ch in "parser".chars() {
        let _ = editor.apply(&Key::Char(ch));
    }
    assert_eq!(editor.text, "please fix the parser.");
    assert!(Shown::of(&editor).marks.is_empty());
}

#[test]
fn sending_by_itself_is_chosen_and_never_runs_a_command_or_a_doubt() {
    let sure = || heard(&[("fix", 0.9), ("it", 0.9)]);
    assert!(!land(sure(), &mut typed(""), false).send, "off unless chosen");
    assert!(land(sure(), &mut typed(""), true).send);
    for start in ["! ", "/quick ", "# "] {
        assert!(!land(sure(), &mut typed(start), true).send, "{start}");
    }
    assert!(!land(heard(&[("/exit", 0.9)]), &mut typed(""), true).send);
    assert!(!land(heard(&[("fix", 0.2)]), &mut typed(""), true).send);
    let mut landing = sure();
    landing.finished = false;
    assert!(!land(landing, &mut typed(""), true).send, "not after an error");
}

/// The talk key pressed at these milliseconds after the start; true when
/// that finished the dictation.
fn pressed_at(times: &[u64]) -> bool {
    let start = Instant::now();
    let mut d = Dictation::with(Voice::scripted(Script::saying("")).start(Listen::default()), Settings::default(), true, start);
    for at in times {
        d.key(&Key::Ctrl(TALK), start + ms(*at));
    }
    d.tick(start + ms(times.last().unwrap() + 200));
    d.finishing
}

#[test]
fn a_second_press_finishes_and_a_held_key_does_not() {
    assert!(pressed_at(&[2000]));
    assert!(pressed_at(&[500]), "a quick second tap, once nothing follows it");
    // Held in a terminal without releases: a delay, then steady repeats.
    let held: Vec<u64> = std::iter::once(500).chain((1..40).map(|n| 500 + n * 33)).collect();
    assert!(!pressed_at(&held));
    let start = Instant::now();
    let mut d = Dictation::with(Voice::scripted(Script::saying("")).start(Listen::default()), Settings::default(), true, start);
    for at in &held {
        d.key(&Key::Ctrl(TALK), start + ms(*at));
        d.tick(start + ms(*at));
    }
    assert!(!d.finishing);
    d.tick(start + ms(held.last().unwrap() + 600));
    assert!(d.finishing, "it stopped repeating: let go");
    let tapped_after: Vec<u64> = held.iter().copied().chain([4000]).collect();
    assert!(pressed_at(&tapped_after));
}

#[test]
fn letting_go_of_a_held_key_finishes_and_a_tap_goes_on() {
    let start = Instant::now();
    let new = || Dictation::with(Voice::scripted(Script::saying("")).start(Listen::default()), Settings::default(), true, start);
    let mut tapped = new();
    tapped.key(&Key::Release(TALK), start + ms(120));
    assert!(!tapped.finishing);
    tapped.key(&Key::Ctrl(TALK), start + ms(300));
    assert!(tapped.finishing, "after a release every press is a new one");
    let mut held = new();
    held.key(&Key::Release(TALK), start + ms(1500));
    assert!(held.finishing);
}

#[test]
fn silence_for_a_minute_ends_it() {
    let mut d = Dictation::scripted(Script::saying("").at_speed(20.0));
    while !d.open() {
        assert!(d.tick(Instant::now()).is_none());
        std::thread::sleep(ms(2));
    }
    d.tick(Instant::now() + ms(59_000));
    assert!(!d.finishing);
    d.tick(Instant::now() + ms(61_000));
    assert!(d.finishing);
    assert!(d.note.as_ref().is_some_and(|note| note.text.contains("silence")));
}

#[test]
fn the_dot_is_filled_only_while_the_microphone_is_open() {
    let now = Instant::now();
    let mut d = Dictation::scripted(Script::saying(""));
    d.since = Some(now);
    for (state, dot, label) in [
        (State::Preparing, '○', "Opening the microphone"),
        (State::Listening, '●', "Listening"),
        (State::Speech, '●', "Hearing you"),
        (State::Finishing, '○', "Finishing"),
    ] {
        d.state = state;
        // Asked to finish, the microphone is open until the engine says so.
        for finishing in [false, true] {
            d.finishing = finishing;
            let row = &d.rows_at(now, 100, None, false, true)[0];
            assert!(row.contains(dot) && row.contains(label), "{row}");
            assert_eq!(row.contains('●'), d.open());
        }
    }
}

#[test]
fn the_status_fits_every_width_and_holds_still() {
    let now = Instant::now();
    let mut d = Dictation::scripted(Script::saying(""));
    d.since = Some(now);
    for width in 20..=200 {
        let mut seen: Option<usize> = None;
        for state in [State::Listening, State::Speech] {
            d.state = state;
            let rows = d.rows_at(now, width, Some("⏸ plan mode on"), false, true);
            assert_eq!(rows.len(), 1);
            assert!(theme::visible_width(&rows[0]) <= width, "{width}: {}", rows[0]);
            let clock = rows[0].find("0:00").map(|at| theme::str_width(&rows[0][..at]));
            assert!(clock.is_some() || width < 24, "{width}: {}", rows[0]);
            if let (Some(before), Some(clock)) = (seen, clock) {
                assert_eq!(before, clock, "nothing moves when speech starts");
            }
            seen = clock;
            if width >= 48 {
                assert!(rows[0].contains("ctrl+t to finish") && rows[0].contains('▁'), "{width}: {}", rows[0]);
            }
        }
    }
    // Without the waveform the state is as clear.
    d.settings.animation = false;
    let row = &d.rows_at(now, 80, None, false, true)[0];
    assert!(row.contains("● Hearing you") && row.contains("0:00") && !row.contains('▁'), "{row}");
}

#[test]
fn a_problem_is_said_whole_at_any_width() {
    let now = Instant::now();
    let mut d = Dictation::scripted(Script::saying(""));
    d.state = State::Listening;
    d.since = Some(now);
    let message = "Your microphone is muted · unmute it in the sound settings";
    d.notice = Some(Notice { kind: crate::voice::NoticeKind::Silent, message: message.into() });
    for width in [40, 50, 80, 120] {
        let rows = d.rows_at(now, width, None, false, true);
        let text = rows.join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(rows.iter().all(|row| theme::visible_width(row) <= width));
        assert!(rows[0].contains('●') && text.contains(message), "{width}: {rows:?}");
    }
}

#[test]
fn only_a_config_that_turned_voice_on_makes_the_key_work() {
    let config: crate::config::AppConfigFile = serde_json::from_str(r#"{"voice": {"microphone": " ", "language": "de", "send": true}}"#).unwrap();
    let settings = Settings::from_config(&config);
    assert_eq!(settings, Settings { on: false, microphone: None, language: Some("de".into()), send: true, animation: true });
    assert_eq!(Settings::from_config(&Default::default()), Settings::default());
}

#[test]
fn the_scripted_stage_directions_play() {
    let script = demo::script("[opening:0] Fix the ~parser [muted] wreck>rerun [ok] it. [pause:0]").at_speed(50.0);
    let mut editor = typed("");
    let mut slot = speaking(script);
    let mut noticed = false;
    play(&mut slot, &mut editor, |d| {
        noticed |= d.notice.is_some();
        d.live.text() == "Fix the parser rerun it."
    });
    assert!(noticed);
    feed(&mut slot, &Key::Enter, &mut editor);
    play(&mut slot, &mut editor, |_| false);
    assert_eq!(editor.text, "Fix the parser rerun it.");
    assert_eq!(Shown::of(&editor).marks, [(8..14, Look::Doubt)]);
}
