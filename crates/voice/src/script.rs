//! A voice engine that plays a script: every state, text, level, notice and
//! error of the real one, with no microphone and no model. For building and
//! testing the interface.

use std::time::Duration;

use super::talk::own_voice::{Covered, OwnVoice};
use super::{
    Backend, Beside, Deafened, DownloadEvent, Event, Level, Listen, LiveText, Microphone, ModelOffer, Notice, Output, Readiness, State,
    Transcript, VoiceError, Word, LEVELS_PER_SECOND,
};

const TICK: Duration = Duration::from_millis(1000 / LEVELS_PER_SECOND as u64);

/// What the fake engine does. Build one with [`Script::saying`], or push
/// [`Step`]s for full control.
#[derive(Clone, Debug)]
pub struct Script {
    pub readiness: Readiness,
    pub microphones: Result<Vec<Microphone>, VoiceError>,
    /// Bytes a second of the pretend download, and how it ends.
    pub download_speed: u64,
    pub download_error: Option<VoiceError>,
    /// How long the microphone takes to open.
    pub opening: Duration,
    pub steps: Vec<Step>,
    /// How long the last pass takes.
    pub finishing: Duration,
    /// How the session ends when it is stopped.
    pub end: Result<Transcript, VoiceError>,
    /// 2 plays twice as fast.
    pub speed: f64,
}

#[derive(Clone, Debug)]
pub enum Step {
    /// Someone talks for this long.
    Talk(Duration),
    Pause(Duration),
    Text(LiveText),
    Notice(Option<Notice>),
    /// From now on the computer plays something, or nothing any more.
    Plays(Beside),
    /// What they say next they say over Meccha's own voice.
    CutsIn,
    /// A halt after what was said since the last [`Step::Said`].
    SoFar,
    /// One thing is said to its end, where listening goes on.
    Said(Transcript),
    /// The session breaks here.
    Fail(VoiceError),
}

impl Script {
    /// Someone dictates `text` at an ordinary pace: words appear as
    /// `changing` and settle a few words later, with a pause after each
    /// sentence. The final text is `text`.
    pub fn saying(text: &str) -> Script {
        let words: Vec<&str> = text.split_whitespace().collect();
        let mut steps = vec![Step::Pause(Duration::from_millis(400))];
        let join = |words: &[&str]| words.join(" ");
        let mut settled = 0;
        for (n, word) in words.iter().enumerate() {
            steps.push(Step::Talk(Duration::from_millis(180 + 25 * word.chars().count().min(12) as u64)));
            let heard = n + 1;
            let sentence_end = word.ends_with(['.', '?', '!', '。']);
            settled = if sentence_end { heard } else { settled.max(heard.saturating_sub(3)) };
            let mut live = LiveText { settled: join(&words[..settled]), changing: join(&words[settled..heard]) };
            if !live.settled.is_empty() && !live.changing.is_empty() {
                live.changing.insert(0, ' ');
            }
            steps.push(Step::Text(live));
            if sentence_end {
                steps.push(Step::Pause(Duration::from_millis(700)));
            }
        }
        let space = |n: usize| if n == 0 { "" } else { " " };
        let word = |(n, w): (usize, &&str)| Word { text: format!("{}{w}", space(n)), confidence: Some(0.95) };
        let words: Vec<Word> = words.iter().enumerate().map(word).collect();
        Script {
            readiness: Readiness::Ready,
            microphones: Ok(vec![
                Microphone { id: "mic-1".into(), name: "Built-in Microphone".into(), is_default: true, muted: false },
                Microphone { id: "mic-2".into(), name: "USB Headset".into(), is_default: false, muted: false },
            ]),
            download_speed: 20_000_000,
            download_error: None,
            opening: Duration::from_millis(120),
            steps,
            finishing: Duration::from_millis(500),
            end: Ok(Transcript { text: words.iter().map(|w| w.text.as_str()).collect(), words, recorded: Duration::ZERO, beside: Beside::Silent }),
            speed: 1.0,
        }
    }

    /// The same, but the model must be downloaded first (`bytes` big).
    pub fn needing_download(mut self, bytes: u64) -> Script {
        self.readiness = Readiness::NeedsModel(ModelOffer {
            name: "Pretend speech model".into(),
            credit: "Example · Apache 2.0".into(),
            bytes,
            done: 0,
            host: "example.com".into(),
            folder: "/tmp/voice".into(),
        });
        self
    }

    pub fn at_speed(mut self, speed: f64) -> Script {
        self.speed = speed.max(0.01);
        self
    }

    fn scaled(&self, time: Duration) -> Duration {
        time.div_f64(self.speed)
    }
}

impl Backend for Script {
    fn readiness(&self) -> Readiness {
        self.readiness.clone()
    }

    fn microphones(&self) -> Result<Vec<Microphone>, VoiceError> {
        self.microphones.clone()
    }

    fn download(&self, progress: &mut dyn FnMut(DownloadEvent) -> bool) {
        let Readiness::NeedsModel(offer) = &self.readiness else {
            progress(DownloadEvent::Done);
            return;
        };
        let (total, mut done) = (offer.bytes, offer.done);
        let step = (self.download_speed / 10).max(1);
        while done < total {
            if !progress(DownloadEvent::Progress { done, total }) {
                return;
            }
            if done >= total / 2 {
                if let Some(error) = &self.download_error {
                    progress(DownloadEvent::Failed(error.clone()));
                    return;
                }
            }
            std::thread::sleep(self.scaled(Duration::from_millis(100)));
            done = (done + step).min(total);
        }
        progress(DownloadEvent::Progress { done, total });
        progress(DownloadEvent::Checking);
        std::thread::sleep(self.scaled(Duration::from_millis(300)));
        progress(DownloadEvent::Done);
    }

    fn listen(&self, options: Listen, out: &Output) {
        out.send(Event::State(State::Preparing));
        out.wait(self.scaled(self.opening));
        out.send(Event::State(State::Listening));
        let mut stage = Stage { script: self, out, state: State::Listening, ticks: 0, quiet: Duration::ZERO, live: LiveText::default(), began: None, beside: Beside::Silent, own: options.own.clone(), over: false, deaf: None };
        // Something was said while nothing counted: all of it is lost.
        let mut lost = false;
        for step in &self.steps {
            if out.stopped() {
                break;
            }
            stage.listens();
            lost |= matches!(step, Step::Talk(_)) && stage.deaf.is_some();
            match step {
                Step::Talk(time) if lost => stage.sound(*time, false, None),
                Step::Text(_) | Step::SoFar if lost => {}
                Step::Said(_) if lost => {
                    (lost, stage.live) = (false, LiveText::default());
                    out.send(Event::Said(Transcript::default(), stage.began.take().unwrap_or_else(std::time::Instant::now)));
                }
                Step::Talk(time) => {
                    stage.began.get_or_insert_with(std::time::Instant::now);
                    stage.sound(*time, true, None);
                }
                Step::Pause(time) => stage.sound(*time, false, options.stop_after_silence),
                Step::Text(live) => {
                    stage.live = live.clone();
                    out.send(Event::Text(live.clone()));
                }
                Step::CutsIn => {
                    stage.over = true;
                    out.send(Event::CutsIn(std::time::Instant::now()));
                }
                Step::SoFar => out.send(Event::SoFar(stage.live.text().trim().to_string())),
                Step::Said(said) => {
                    (stage.live, stage.over) = (LiveText::default(), false);
                    let began = stage.began.take().unwrap_or_else(std::time::Instant::now);
                    out.send(Event::Said(Transcript { beside: stage.beside, ..said.clone() }, began));
                }
                Step::Plays(sounds) => stage.beside = *sounds,
                Step::Notice(notice) => out.send(Event::Notice(notice.clone())),
                Step::Fail(error) => return out.fail(error.clone(), stage.live.text()),
            }
            if stage.enough(options.stop_after_silence) {
                break;
            }
        }
        while !out.stopped() && !stage.enough(options.stop_after_silence) {
            stage.sound(TICK, false, options.stop_after_silence);
        }
        if !out.cancelled() {
            out.send(Event::State(State::Finishing));
            out.wait(self.scaled(self.finishing));
        }
        if out.cancelled() {
            return out.send(Event::Cancelled);
        }
        match &self.end {
            Ok(end) => {
                out.send(Event::Final(Transcript { recorded: TICK * stage.ticks, beside: stage.beside, ..end.clone() }));
            }
            Err(error) => out.fail(error.clone(), stage.live.text()),
        }
    }
}

/// The pretend microphone while it is open.
struct Stage<'a> {
    script: &'a Script,
    out: &'a Output,
    state: State,
    ticks: u32,
    /// Silence since the last speech.
    quiet: Duration,
    live: LiveText,
    /// When the person began with what they say now.
    began: Option<std::time::Instant>,
    beside: Beside,
    own: Option<std::sync::Arc<OwnVoice>>,
    /// They speak over it.
    over: bool,
    deaf: Option<Covered>,
}

impl Stage<'_> {
    /// As the engine does it: while this computer plays, nothing counts.
    fn listens(&mut self) {
        let deaf = self.own.as_ref().and_then(|own| match self.beside {
            _ if own.is_heard() => (!self.over).then_some(Covered::OwnVoice),
            Beside::Sounds => Some(Covered::Loudspeaker),
            _ => None,
        });
        if deaf != self.deaf {
            self.deaf = deaf;
            self.out.send(Event::Deaf(deaf.map(|why| Deafened { why, cut: self.began.is_some() })));
        }
    }

    fn enough(&self, limit: Option<Duration>) -> bool {
        self.live != LiveText::default() && limit.is_some_and(|limit| self.quiet >= limit)
    }

    fn sound(&mut self, time: Duration, speech: bool, limit: Option<Duration>) {
        let state = if speech { State::Speech } else { State::Listening };
        if state != self.state {
            self.state = state;
            self.out.send(Event::State(state));
        }
        let mut left = time;
        while !left.is_zero() && !self.out.stopped() && !self.enough(limit) {
            self.listens();
            let t = self.ticks as f32;
            // Syllables: a slow swell with faster ripples on it.
            let voice = 0.55 + 0.25 * (t * 0.55).sin() + 0.12 * (t * 1.7).sin() + 0.06 * (t * 4.1).cos();
            let height = if speech { voice } else { 0.04 + 0.02 * (t * 0.9).sin() };
            self.out.level(Level { height, speech, clipped: false });
            self.ticks += 1;
            self.quiet = if speech { Duration::ZERO } else { self.quiet + TICK };
            self.out.wait(self.script.scaled(TICK));
            left = left.saturating_sub(TICK);
        }
    }
}
