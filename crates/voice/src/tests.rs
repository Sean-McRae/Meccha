use super::script::{Script, Step};
use super::*;

async fn all(session: &mut Session) -> Vec<Event> {
    let mut events = Vec::new();
    while let Some(event) = session.next().await {
        events.push(event);
    }
    events
}

fn fast(text: &str) -> Script {
    Script::saying(text).at_speed(50.0)
}

#[tokio::test]
async fn a_scripted_session_runs_through_every_state_and_settles_its_text() {
    let mut session = Voice::scripted(fast("Rename the parser. Then run the tests.")).start(Listen {
        stop_after_silence: Some(Duration::from_millis(1500)),
        ..Default::default()
    });
    let events = all(&mut session).await;
    let states: Vec<State> = events.iter().filter_map(|e| if let Event::State(s) = e { Some(*s) } else { None }).collect();
    assert_eq!(states[..3], [State::Preparing, State::Listening, State::Speech]);
    assert_eq!(states.last(), Some(&State::Finishing));
    let mut settled = String::new();
    for event in &events {
        if let Event::Text(live) = event {
            assert!(live.settled.starts_with(&settled), "settled text changed: {settled:?} to {:?}", live.settled);
            settled = live.settled.clone();
        }
    }
    let Some(Event::Final(end)) = events.last() else { panic!("no final text: {events:?}") };
    assert_eq!(end.text, "Rename the parser. Then run the tests.");
    assert_eq!(end.words.len(), 7);
    assert!(session.levels(10).len() == 10 && session.level_count() > 100);
}

#[tokio::test]
async fn stop_gives_the_text_and_cancel_gives_nothing() {
    let voice = Voice::scripted(fast("One two three."));
    let mut session = voice.start(Listen::default());
    session.stop();
    assert!(matches!(all(&mut session).await.last(), Some(Event::Final(_))));
    let mut session = voice.start(Listen::default());
    session.cancel();
    session.stop(); // a late stop does not undo a cancel
    let events = all(&mut session).await;
    assert_eq!(events.last(), Some(&Event::Cancelled));
    assert!(!events.iter().any(|e| matches!(e, Event::Final(_))));
}

#[tokio::test]
async fn a_failure_keeps_the_live_text() {
    let mut script = fast("Keep these words");
    let error = VoiceError::new(ErrorKind::MicrophoneGone, "The microphone was unplugged", "Plug it in and start again");
    script.steps.push(Step::Fail(error.clone()));
    let mut session = Voice::scripted(script).start(Listen::default());
    let events = all(&mut session).await;
    assert_eq!(events.last(), Some(&Event::Failed(Failure { error, text: "Keep these words".into() })));
}

#[tokio::test]
async fn a_scripted_download_reports_progress_to_the_end() {
    let voice = Voice::scripted(fast("x").needing_download(100_000_000));
    assert!(matches!(voice.readiness(), Readiness::NeedsModel(_)));
    let mut download = voice.download();
    let mut last = 0;
    let mut events = Vec::new();
    while let Some(event) = download.next().await {
        if let DownloadEvent::Progress { done, total } = event {
            assert!(done >= last && total == 100_000_000);
            last = done;
        }
        events.push(event);
    }
    assert_eq!(last, 100_000_000);
    assert_eq!(events[events.len() - 2..], [DownloadEvent::Checking, DownloadEvent::Done]);
}
