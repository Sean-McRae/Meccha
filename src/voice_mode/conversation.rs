//! One talk from the moment the mode is switched on until it is off: what is
//! heard, what is said, and who has the word.

use super::consent::{self, Needs};
use super::{lock, own, Do, Hands, News, Port, Remark, HEARD, REMARKS};
use crate::dictate;
use crate::{pace, presence};
use crate::voice::aloud::{markdown::Reading, Sentence};
use crate::voice::talk::hears::{self, Heard};
use crate::voice::talk::mouth::{self, Mouth};
use crate::voice::talk::natural;
use crate::voice::talk::own_voice::{Covered, OwnVoice};
use crate::voice::talk::says::{Opens, Says, Told};
use crate::voice::{capture::echo::Played, features::RATE, sound::Resampler};
use crate::voice::{play, talk, Beside, Deafened, Event, Listen, Session, State, VoiceError};
use crate::voice_cli::{error_json, not_ready};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tokio::sync::oneshot;

/// How loud it is, told this often.
const LEVELS: Duration = Duration::from_millis(50);
/// The room, the loudspeaker and the microphone are late by up to this: so
/// long after it ended the own voice may still be heard.
const LATE: Duration = Duration::from_millis(300);
/// Who goes on sooner than this after their last word may have only stopped
/// to think.
const THINKS: Duration = Duration::from_secs(4);
/// It is silent sooner than this once it was told to be.
const SILENT: Duration = Duration::from_millis(200);

/// What this computer plays: meanwhile nothing the microphone hears counts.
fn played() -> Result<Box<dyn FnMut() -> Result<Vec<f32>, String>>, String> {
    let mut ears = meccha_ears::open(&meccha_ears::Target::Everything)?;
    let mut slower = Resampler::between(meccha_ears::RATE, RATE as u32);
    let mono = |sound: Vec<f32>| sound.chunks_exact(meccha_ears::CHANNELS).map(|both| both.iter().sum::<f32>() / meccha_ears::CHANNELS as f32).collect::<Vec<_>>();
    Ok(Box::new(move || Ok(slower.push(&mono(ears.read()?)))))
}

/// Whom a sentence belongs to.
enum Whose {
    Reply,
    /// The question with this id.
    Ask(String),
    Remark(oneshot::Sender<bool>),
    /// Meccha's own word about the mode.
    Mode,
}

struct Line {
    n: u64,
    text: String,
    language: String,
    whose: Whose,
}

struct Question {
    say: String,
    labels: Vec<String>,
}

/// A yes to a question that was asked longer ago may be meant for something
/// else: it is asked again.
const FRESH: Duration = Duration::from_secs(45);

/// An open question.
struct Asking {
    id: String,
    /// Those that can be answered by voice, else none: then the screen does.
    questions: Vec<Question>,
    answers: Vec<Value>,
    /// What is said, and what allows it where it allows something.
    say: String,
    needs: Needs,
    /// It was put. One at a time, or nobody knows what a yes was for.
    put: bool,
    /// When it began to be said: words from before are no answer to it.
    begun: Option<Instant>,
    /// It was said in whole once, not only a reminder of it.
    whole: bool,
    /// When Meccha had finished saying it: a yes from before is none.
    ended: Option<Instant>,
}

struct Talk<'a> {
    port: &'a dyn Port,
    hands: Hands,
    settings: dictate::Settings,
    session: Option<Session>,
    muted: bool,
    /// The microphone is opening.
    opening: bool,
    speech: bool,
    /// Its own voice, for the microphone to know of.
    own: Arc<OwnVoice>,
    /// Nothing that is heard counts now, and whether something was lost by it.
    deaf: Option<Covered>,
    lost: bool,
    /// Whether this computer played something while the last words were said.
    beside: Beside,
    /// Since when something is heard, and what of it is the person's.
    since: Option<Instant>,
    /// They speak over its own voice, as it seems.
    cuts_in: bool,
    /// Their last message, and when its last word was over.
    before: Option<(String, Instant)>,
    live: String,
    /// All that was said, while it is not known whether that is the end.
    so_far: Option<String>,
    says: Says,
    told: UnboundedReceiver<Told>,
    count: u64,
    /// What was given to the voice and is not heard to its end.
    line: VecDeque<Line>,
    /// The one that sounds.
    sounds: Option<u64>,
    /// How far the last one was heard that was cut off.
    cut: Option<f32>,
    /// The sentence that was held, and how many bytes of it had been said.
    halted: Option<(u64, usize)>,
    /// What of the reply they had heard when it was silenced, for the agent.
    upto: Option<String>,
    /// The last sentence heard to its end.
    last: String,
    /// Silent while the person speaks; the line waits.
    held: bool,
    loud: f32,
    /// When it last had something to say.
    spoke: Instant,
    /// The voice does not work, and it was said.
    failed: bool,
    /// It was said that this turn did not work.
    broke: bool,
    reading: Reading,
    /// A reply is being written.
    writes: bool,
    /// The rest of it is not said any more.
    dropped: bool,
    /// "Quiet": until they speak to it again, and for remarks until the end.
    quiet: bool,
    no_remarks: bool,
    asks: Vec<Asking>,
    remarks: Vec<(Remark, oneshot::Sender<bool>)>,
    messages: u64,
    /// It was said that it listens now.
    ready: bool,
    state: &'static str,
}

/// The voice that speaks, and where. A scripted session is silent: no test
/// makes a sound.
fn voice() -> (Box<dyn Mouth>, Opens) {
    if is_scripted() {
        return (Box::new(talk::mouth::Silent), loudspeaker());
    }
    (mouth::chosen(), loudspeaker())
}

fn is_scripted() -> bool {
    cfg!(debug_assertions) && std::env::var_os("MECCHA_VOICE_SCRIPT").is_some()
}

fn loudspeaker() -> Opens {
    if is_scripted() {
        return Box::new(|rate| Ok(Box::new(play::Nowhere::new(rate))));
    }
    Box::new(play::own)
}

/// It listens from now on: a short sound says so to who looks elsewhere. Not
/// by its voice, which would have to be told apart from the person.
fn says_ready(own: &Arc<OwnVoice>) {
    let own = Arc::downgrade(own);
    // Without it the screen says the same.
    let _ = std::thread::Builder::new().name("voice-ready".into()).spawn(move || {
        let Ok(mut speaker) = loudspeaker()(play::READY_RATE) else { return };
        let sound = play::ready();
        // Ended meanwhile.
        let Some(own) = own.upgrade() else { return };
        own.rings_for(Duration::from_secs_f64(sound.len() as f64 / f64::from(play::READY_RATE)));
        for part in sound.chunks((play::READY_RATE / 1000 * play::PIECE) as usize) {
            if speaker.play(part).is_err() {
                return;
            }
        }
        // Its last moment still waits in the system.
        std::thread::sleep(Duration::from_millis(u64::from(play::AHEAD) + 20));
    });
}

/// Holds it until the end, whose event is returned.
pub(super) async fn hold(hands: Hands, port: &dyn Port, mut news: UnboundedReceiver<News>) -> Value {
    port.tell(json!({"type": "state", "state": "preparing"}));
    // The settings may have been changed in another window.
    dictate::reload_settings();
    if let Some(event) = not_ready(dictate::engine().readiness()) {
        return event;
    }
    dictate::note_use();
    let (tell, told) = unbounded_channel();
    // What the person says finds the model free.
    let _spare = crate::swarm::order::spare();
    let _unsaid = Unsaid;
    let (mouth, opens) = voice();
    let own = Arc::<OwnVoice>::default();
    let mut talk = Talk {
        port,
        hands,
        settings: dictate::settings(),
        session: None,
        muted: false,
        opening: false,
        speech: false,
        own: own.clone(),
        deaf: None,
        lost: false,
        beside: Beside::default(),
        since: None,
        cuts_in: false,
        before: None,
        live: String::new(),
        so_far: None,
        says: Says::new(mouth, opens, tell, own),
        told,
        count: 0,
        line: VecDeque::new(),
        sounds: None,
        cut: None,
        halted: None,
        upto: None,
        last: String::new(),
        held: false,
        loud: 0.0,
        spoke: Instant::now(),
        failed: false,
        broke: false,
        reading: Reading::default(),
        writes: false,
        dropped: false,
        quiet: false,
        no_remarks: false,
        asks: Vec::new(),
        remarks: Vec::new(),
        messages: 0,
        ready: false,
        state: "preparing",
    };
    if hands == Hands::Free {
        talk.open();
    }
    let mut frame = tokio::time::interval(LEVELS);
    frame.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut levels = 0;
    loop {
        tokio::select! {
            biased;
            new = news.recv() => match new {
                None | Some(News::Do(Do::Stop)) => return json!({"type": "ended"}),
                Some(new) => talk.news(new).await,
            },
            Some(told) = talk.told.recv() => talk.told(told),
            event = heard(&mut talk.session) => {
                if let Some(end) = talk.heard(event).await {
                    return end;
                }
            }
            _ = frame.tick() => {
                talk.levels(&mut levels);
                talk.try_remark();
            }
        }
        talk.tell_state();
    }
}

/// Nothing is being said any more when this goes.
struct Unsaid;

impl Drop for Unsaid {
    fn drop(&mut self) {
        presence::says(None);
        presence::types(false);
    }
}

async fn heard(session: &mut Option<Session>) -> Option<Event> {
    match session {
        Some(session) => session.next().await,
        None => std::future::pending().await,
    }
}

impl Talk<'_> {
    // ── The microphone ──────────────────────────────────────────────────

    fn open(&mut self) {
        // While a key is held, no pause is the end.
        let goes_on: Option<fn(&str) -> Duration> = (self.hands == Hands::Free).then_some(talk::turn::pause);
        self.opening = true;
        // A made-up machine may have one way for both, the loudspeaker and
        // the person (`.github/workflows/talk.yml`).
        let alone = cfg!(debug_assertions) && std::env::var_os("MECCHA_VOICE_ALONE").is_some();
        let played: Option<Played> = (!alone).then_some(played);
        self.session = Some(dictate::engine().start(Listen { goes_on, played, own: Some(self.own.clone()), room: Some(crate::config::config_dir().join("voice-room")), ..dictate::listen(&self.settings) }));
    }

    /// Dropping the session closes the microphone and forgets what was said.
    fn close(&mut self) {
        self.session = None;
        (self.opening, self.speech, self.since, self.cuts_in) = (false, false, None, false);
        self.deafened(None);
        self.goes_on();
        self.shows(String::new());
    }

    /// What it has said itself since then, as the microphone may hear it.
    fn own(since: Instant) -> String {
        own::text(since.checked_sub(LATE).unwrap_or(since))
    }

    /// What the session reports. The mode ends with what is returned.
    async fn heard(&mut self, event: Option<Event>) -> Option<Value> {
        match event {
            Some(Event::State(state)) => {
                self.opening = state == State::Preparing;
                self.speech = state == State::Speech;
                if self.speech {
                    presence::types(true);
                    self.since.get_or_insert_with(Instant::now);
                    self.wakes();
                    // Over its own voice it may be that itself: `CutsIn`.
                    if self.sounds.is_none() {
                        self.wait();
                    }
                }
            }
            // Silent at once; whether it was more than a sound is seen then.
            Some(Event::CutsIn(began)) => {
                pace::mark("cut in on");
                self.cuts_in = true;
                self.since.get_or_insert(began);
                self.wait();
            }
            Some(Event::Deaf(why)) => self.deafened(why),
            // Of what was thrown away.
            Some(Event::Text(_)) if self.deaf.is_some() => {}
            Some(Event::Text(live)) => {
                let text = live.text();
                if self.so_far.as_deref() != Some(text.trim()) {
                    self.goes_on();
                }
                let own = Self::own(*self.since.get_or_insert_with(Instant::now));
                let theirs = match hears::heard(&text, &own, !own.is_empty()) {
                    Heard::Words(words) => words,
                    Heard::Stop | Heard::Quiet => text.trim().to_string(),
                    Heard::Nothing | Heard::Along => String::new(),
                };
                // Over its own voice it takes more than a sound to cut in.
                let cuts_in = if own.is_empty() { !theirs.is_empty() } else { hears::cuts_in(&text, &own) };
                if cuts_in {
                    self.wait();
                }
                self.shows(theirs);
            }
            Some(Event::Notice(notice)) => {
                self.port.tell(json!({"type": "notice", "kind": notice.as_ref().map(|n| format!("{:?}", n.kind)), "message": notice.as_ref().map(|n| n.message.clone())}));
            }
            Some(Event::SoFar(text)) => {
                let began = *self.since.get_or_insert_with(Instant::now);
                self.halts(text, began);
            }
            Some(Event::Said(said, began)) => {
                self.beside = said.beside;
                pace::mark_at("speech over", began + said.recorded);
                pace::mark("understood");
                self.said(&said.text, began, began + said.recorded).await;
            }
            Some(Event::Final(said)) => {
                let began = self.since.unwrap_or_else(Instant::now);
                self.beside = said.beside;
                let text = if said.text.trim().is_empty() { self.live.clone() } else { said.text };
                self.close();
                self.said(&text, began, Instant::now()).await;
            }
            Some(Event::Cancelled) => self.close(),
            Some(Event::Failed(failure)) => {
                let mut value = error_json(&failure.error);
                value["text"] = json!(if failure.text.trim().is_empty() { self.live.trim() } else { failure.text.trim() });
                return Some(value);
            }
            None => self.close(),
        }
        None
    }

    /// Whether what is heard counts, in words for the person.
    fn deafened(&mut self, now: Option<Deafened>) {
        let why = now.map(|now| now.why);
        if why == self.deaf {
            return;
        }
        self.deaf = why;
        self.lost |= now.is_some_and(|now| now.cut);
        if why.is_some() {
            // What they had begun to say comes to nothing.
            self.since = None;
            presence::types(false);
            self.goes_on();
            self.shows(String::new());
            if self.hands == Hands::Free {
                self.go_on();
            }
        }
        let mut say = match why {
            Some(Covered::OwnVoice) => "I can't tell our voices apart here. Click or press Esc to interrupt.".to_string(),
            Some(Covered::Loudspeaker) => "This computer is playing something. I listen again when it is silent.".to_string(),
            None => String::new(),
        };
        if self.lost {
            say = format!("Your last words were lost, please say them again. {say}").trim_end().to_string();
        }
        self.lost &= why.is_some();
        let why = why.map(|why| if why == Covered::OwnVoice { "speaks" } else { "plays" });
        self.port.tell(json!({"type": "deaf", "why": why, "message": say}));
    }

    fn shows(&mut self, live: String) {
        if live != self.live {
            self.port.tell(json!({"type": "text", "text": live}));
            self.live = live;
        }
    }

    /// It may be all they wanted to say. Where it would be a message, the
    /// answer is begun meanwhile (`crate::agent::thinks_ahead`).
    fn halts(&mut self, text: String, began: Instant) {
        if self.port.works() || !self.line.is_empty() || !self.asks.is_empty() {
            return;
        }
        let own = Self::own(began);
        if let Heard::Words(words) = hears::heard(&text, &own, !own.is_empty()) {
            self.so_far = Some(text);
            presence::says(Some(words));
        }
    }

    /// It was not all, or it is none of a message.
    fn goes_on(&mut self) {
        self.so_far = None;
        presence::says(None);
    }

    /// One thing was said to its end.
    async fn said(&mut self, text: &str, began: Instant, ended: Instant) {
        let own = Self::own(began);
        let heard = hears::heard(text, &own, !own.is_empty());
        self.since = None;
        // Who speaks over it is told apart by their sound; how well that
        // works here shows in what they said.
        match std::mem::take(&mut self.cuts_in) {
            true if heard == Heard::Nothing => self.own.doubt(),
            true => self.own.trust(),
            false => {}
        }
        presence::types(false);
        if !matches!(heard, Heard::Words(_)) || self.so_far.as_deref() != Some(text) {
            self.goes_on();
        }
        self.so_far = None;
        self.shows(String::new());
        if !matches!(heard, Heard::Nothing) {
            presence::note_key();
        }
        match heard {
            // "Yes" is also what a listener says; as one of the answers it is one.
            Heard::Along if self.is_choice(text) && self.answers(text, began).await => {}
            Heard::Along if hears::yes(text) && self.asks_leave() && self.answers(text, began).await => {}
            // What allows it has just been said by Meccha itself, word for word.
            Heard::Nothing if self.repeats_order(text, began) && self.answers(text, began).await => {}
            Heard::Nothing | Heard::Along => self.go_on(),
            Heard::Stop => {
                self.silent().await;
                // Also when no turn runs: what goes on beside it ends as well.
                self.port.interrupt();
            }
            Heard::Quiet => {
                self.silent().await;
                (self.quiet, self.no_remarks) = (true, true);
                self.remarks.retain(|(remark, _)| remark.answers);
            }
            Heard::Words(words) => {
                if !self.answers(&words, began).await {
                    self.message(&words, began, ended).await;
                }
            }
        }
    }

    async fn message(&mut self, words: &str, began: Instant, ended: Instant) {
        self.cut_off().await;
        let mut whole = words.to_string();
        let mut note: Vec<String> = self.upto.take().into_iter().collect();
        if let Some((first, _)) = self.before.take().filter(|(_, over)| began.saturating_duration_since(*over) < THINKS) {
            whole = format!("{first} {words}");
            note.push(format!(
                "They went on moments after \"{first}\": they may only have stopped to think. If so, what they want is \"{whole}\": answer that as one. \
                What you have already done for the first part is done; do not do it again."
            ));
        }
        self.before = Some((whole, ended));
        *lock(&HEARD) = (!note.is_empty()).then(|| note.join("\n"));
        (self.quiet, self.broke) = (false, false);
        self.last.clear();
        self.messages += 1;
        let id = format!("said-{}-{}", uuid::Uuid::new_v4().simple(), self.messages);
        self.port.tell(json!({"type": "said", "message": id, "text": words}));
        pace::mark("a message");
        super::spoke(words);
        self.port.send(&id, words);
    }

    // ── The voice ───────────────────────────────────────────────────────

    fn say(&mut self, text: String, language: &str, whose: Whose) {
        if text.trim().is_empty() {
            return;
        }
        self.count += 1;
        self.spoke = Instant::now();
        pace::mark("to say");
        self.says.say(self.count, &text, language);
        self.line.push_back(Line { n: self.count, text, language: language.to_string(), whose });
    }

    /// The voice gives its memory back when nothing was said for a while. It
    /// is loaded again while they speak: the answer does not wait for it.
    fn wakes(&mut self) {
        if !self.line.is_empty() || self.spoke.elapsed() < natural::KEEP_SHORT {
            return;
        }
        self.spoke = Instant::now();
        tokio::task::spawn_blocking(|| {
            let settings = crate::voice::settings::Settings::load().unwrap_or_default();
            let english = settings.language.as_deref().is_none_or(|l| l == natural::LANGUAGE);
            if let Some(speaker) = mouth::speaker(&settings).filter(|_| english && mouth::is_natural(&settings, natural::LANGUAGE)) {
                natural::warm_up(speaker);
            }
        });
    }

    fn reply(&mut self, sentences: Vec<Sentence>) {
        if self.dropped || self.quiet {
            return;
        }
        for sentence in sentences {
            self.upto = None;
            self.say(sentence.say, sentence.language, Whose::Reply);
        }
    }

    /// Silent, and what it has to say waits.
    fn wait(&mut self) {
        if !self.held {
            self.held = true;
            self.says.hold();
        }
    }

    /// It was no interruption: on from the word where it was held.
    fn go_on(&mut self) {
        self.cut = None;
        if std::mem::take(&mut self.held) {
            self.says.go_on();
        }
    }

    /// Silent, and nothing of what waits is said any more.
    async fn silent(&mut self) {
        self.says.hush();
        // How far it was heard is known in a moment.
        let until = tokio::time::Instant::now() + SILENT;
        while self.sounds.is_some() {
            match tokio::time::timeout_at(until, self.told.recv()).await {
                Ok(Some(told)) => self.told(told),
                _ => break,
            }
        }
        self.held = false;
        self.says.go_on();
        self.halted = None;
        self.line.clear();
        self.dropped = self.writes;
        self.reading = Reading::default();
    }

    /// The same by the person, who may not have heard all of a reply.
    async fn cut_off(&mut self) {
        let reply = self.line.front().is_some_and(|line| matches!(line.whose, Whose::Reply));
        let front = self.line.front().map(|line| line.text.clone()).unwrap_or_default();
        self.silent().await;
        let part = hears::up_to(&front, self.cut.take().unwrap_or(0.0)).to_string();
        if reply {
            let upto = [self.last.as_str(), part.as_str()].join(" ");
            self.upto = Some(match upto.trim() {
                "" => "They spoke before they heard anything of your last answer.".to_string(),
                upto => format!("They cut in while you were speaking. The last they heard was \"{upto}\", and nothing after it."),
            });
        }
    }

    fn place(&self, n: u64) -> Option<usize> {
        self.line.iter().position(|line| line.n == n)
    }

    fn told(&mut self, told: Told) {
        match told {
            Told::Begins(n) => {
                let Some(at) = self.place(n) else { return };
                pace::mark("sounds");
                self.sounds = Some(n);
                self.cut = None;
                own::begins(&self.line[at].text, self.halted.take().filter(|(of, _)| *of == n).map_or(0, |(_, said)| said));
                if let Whose::Ask(id) = &self.line[at].whose {
                    if let Some(ask) = self.asks.iter_mut().find(|ask| ask.id == *id) {
                        ask.begun.get_or_insert_with(Instant::now);
                    }
                }
                self.port.tell(json!({"type": "speaks", "n": n, "text": self.line[at].text}));
            }
            Told::Ends(n) => {
                self.sounds = None;
                own::ends(None);
                if let Some(line) = self.place(n).and_then(|at| self.line.remove(at)) {
                    match line.whose {
                        Whose::Reply => self.last = line.text,
                        Whose::Remark(tell) => _ = tell.send(true),
                        Whose::Ask(id) => {
                            if let Some(ask) = self.asks.iter_mut().find(|ask| ask.id == id) {
                                ask.whole |= line.text == ask.say;
                                ask.ended = Some(Instant::now());
                            }
                        }
                        Whose::Mode => {}
                    }
                }
                self.port.tell(json!({"type": "spoken", "n": n, "heard": 1.0}));
            }
            Told::Cut { id, heard } => {
                self.sounds = None;
                self.cut = Some(heard);
                self.loud = 0.0;
                own::ends(Some(heard));
                self.port.tell(json!({"type": "spoken", "n": id, "heard": (f64::from(heard) * 100.0).round() / 100.0}));
                // It would come too late.
                self.line.retain(|line| !matches!(line.whose, Whose::Remark(_)));
            }
            Told::Halts { id, heard } => {
                pace::mark("silent");
                self.sounds = None;
                self.cut = Some(heard);
                self.loud = 0.0;
                own::ends(Some(heard));
                if let Some(at) = self.place(id) {
                    // It goes on with the last word or two once more.
                    let said = hears::up_to(&self.line[at].text, heard);
                    let again = said.char_indices().rev().filter(|(_, c)| c.is_whitespace()).nth(1).map_or(0, |(at, _)| at);
                    self.halted = Some((id, again));
                }
                self.port.tell(json!({"type": "spoken", "n": id, "heard": (f64::from(heard) * 100.0).round() / 100.0}));
            }
            Told::Failed(n, error) => {
                if self.sounds == Some(n) {
                    own::ends(Some(0.0));
                }
                self.sounds = None;
                if let Some(line) = self.place(n).and_then(|at| self.line.remove(at)) {
                    // They read it instead.
                    if let Whose::Ask(id) = line.whose {
                        self.asks.iter_mut().filter(|ask| ask.id == id).for_each(|ask| ask.begun = Some(Instant::now()));
                    }
                }
                self.no_voice(&error);
            }
            Told::Level(loud) => self.loud = loud,
            Told::Silent => self.loud = 0.0,
        }
    }

    /// Said once: the answers are on the screen all the same.
    fn no_voice(&mut self, error: &VoiceError) {
        if !std::mem::replace(&mut self.failed, true) {
            self.port.tell(json!({"type": "notice", "kind": "NoVoice", "message": error.to_string()}));
        }
    }

    // ── What the session does ───────────────────────────────────────────

    async fn news(&mut self, new: News) {
        match new {
            News::Do(what) => self.do_it(what).await,
            News::Text(text) => {
                if !self.writes {
                    pace::mark("words");
                }
                self.writes = true;
                let sentences = self.reading.more(&text);
                self.reply(sentences);
            }
            News::Whole => {
                let sentences = self.reading.end();
                self.reply(sentences);
                (self.writes, self.dropped) = (false, false);
            }
            News::Discarded => {
                self.reading = Reading::default();
                (self.writes, self.dropped) = (false, false);
                self.without(|whose| matches!(whose, Whose::Reply));
            }
            News::Over(failed) => {
                let sentences = self.reading.end();
                self.reply(sentences);
                (self.writes, self.dropped) = (false, false);
                if failed && !self.quiet && !std::mem::replace(&mut self.broke, true) {
                    self.say("That did not work. What went wrong is on the screen.".into(), "en", Whose::Mode);
                }
            }
            News::Asked(event) => self.asked(&event),
            News::Settled(id) => {
                self.asks.retain(|ask| ask.id != id);
                self.without(|whose| matches!(whose, Whose::Ask(of) if *of == id));
                self.put_next();
            }
            News::Remark(remark, tell) => {
                self.remarks.retain(|(other, _)| other.about != remark.about);
                if remark.answers || !self.no_remarks {
                    self.remarks.push((remark, tell));
                }
            }
        }
    }

    /// Nothing of these is said any more; the rest goes on.
    fn without(&mut self, which: impl Fn(&Whose) -> bool) {
        if !self.line.iter().any(|line| which(&line.whose)) {
            return;
        }
        self.line.retain(|line| !which(&line.whose));
        self.halted = None;
        self.says.hush();
        for line in &self.line {
            self.says.say(line.n, &line.text, &line.language);
        }
    }

    async fn do_it(&mut self, what: Do) {
        match what {
            Do::Stop => {}
            Do::Mute => {
                self.muted = true;
                self.close();
                self.go_on();
            }
            Do::Unmute => {
                self.muted = false;
                if self.hands == Hands::Free && self.session.is_none() {
                    self.open();
                }
            }
            Do::Hush => self.cut_off().await,
            Do::Press => {
                if self.hands == Hands::Key && self.session.is_none() {
                    self.muted = false;
                    self.wait();
                    self.open();
                }
            }
            Do::Release => {
                if let Some(session) = self.session.as_ref().filter(|_| self.hands == Hands::Key) {
                    session.stop();
                }
            }
        }
    }

    // ── Questions ───────────────────────────────────────────────────────

    fn asked(&mut self, event: &Value) {
        let text = |value: &Value| value.as_str().unwrap_or("").trim().to_string();
        let id = text(&event["id"]);
        let all: Vec<&Value> = event["questions"].as_array().into_iter().flatten().collect();
        // Only what the agent itself wants to know. What allows something,
        // what is secret and what belongs to a command is for the screen.
        let spoken = event["kind"] == "question" && event["tool_use_id"].is_string() && !all.is_empty() && !all.iter().any(|q| q["secret"] == true);
        let label = |option: &Value| text(&option["label"]);
        let question = |q: &&Value| Question { say: text(&q["question"]), labels: q["options"].as_array().into_iter().flatten().map(label).collect() };
        // It is told again when something about it changes.
        if self.asks.iter().any(|ask| ask.id == id) {
            return;
        }
        let questions: Vec<Question> = if spoken { all.iter().map(question).collect() } else { Vec::new() };
        let (say, needs) = match questions.first() {
            Some(first) => (words_of(first), Needs::Screen),
            None => {
                let mut event = event.clone();
                if let Some(question) = all.first().map(|q| text(&q["question"])).filter(|q| !q.is_empty()) {
                    event["title"] = json!(question);
                }
                consent::of(&event)
            }
        };
        self.asks.push(Asking { id, questions, answers: Vec::new(), say, needs, put: false, begun: None, whole: false, ended: None });
        self.put_next();
    }

    /// Asks what is open, one after the other.
    fn put_next(&mut self) {
        let Some(ask) = self.asks.first_mut().filter(|ask| !ask.put) else { return };
        ask.put = true;
        let (id, say, aloud) = (ask.id.clone(), ask.say.clone(), !ask.questions.is_empty() || ask.needs != Needs::Screen);
        self.port.tell(json!({"type": "question", "ask": id, "say": say, "aloud": aloud}));
        self.say(say, "en", Whose::Ask(id));
    }

    /// Whether it is one of the answers to the question that is open.
    fn is_choice(&self, text: &str) -> bool {
        self.asks.first().and_then(|ask| ask.questions.get(ask.answers.len())).is_some_and(|question| hears::choice(text, &question.labels).is_some())
    }

    /// Whether what is open can be allowed by voice.
    fn asks_leave(&self) -> bool {
        self.asks.first().is_some_and(|ask| ask.needs != Needs::Screen)
    }

    /// Whether they are the order that was asked for, begun after the asking.
    fn repeats_order(&self, text: &str, began: Instant) -> bool {
        self.asks.first().is_some_and(|ask| ask.ended.is_some_and(|ended| began >= ended) && ask.needs.are_met_by(text))
    }

    /// Whether these words answer the question that is open, or turn it down.
    async fn answers(&mut self, words: &str, began: Instant) -> bool {
        let Some(ask) = self.asks.first_mut().filter(|ask| ask.begun.is_some_and(|begun| began >= begun)) else { return false };
        let id = ask.id.clone();
        let Some(question) = ask.questions.get(ask.answers.len()) else {
            // It allows something. A no is enough to leave it, whoever says it.
            if hears::no(words) {
                self.port.tell(json!({"type": "heard", "ask": id, "text": words, "means": "deny"}));
                self.silent().await;
                self.port.answer(&id, json!({"choice": "deny"}));
                return true;
            }
            let fits = ask.needs.are_met_by(words);
            if !fits && !hears::agrees(words) {
                return false;
            }
            let (beside, now) = (self.beside, Instant::now());
            let heard_out = ask.whole && ask.ended.is_some_and(|ended| began >= ended);
            // Its own last word is still in the room.
            let quick = ask.ended.is_some_and(|ended| began < ended + Duration::from_millis(600));
            let fresh = ask.ended.is_some_and(|ended| now.duration_since(ended) < FRESH);
            let more = match &ask.needs {
                Needs::Screen => "Please allow it on the screen.".to_string(),
                _ if !ask.whole => ask.say.clone(),
                _ if beside == Beside::Sounds && quick => "Once more, please.".into(),
                _ if beside == Beside::Sounds => "This computer is playing something, so I cannot be sure that it was you. Say it again when it is silent, or allow it on the screen.".into(),
                _ if beside == Beside::Unknown => "I cannot tell what this computer plays, so please allow it on the screen.".into(),
                Needs::Order(order) if !fits => format!("To allow it, say: {order}."),
                Needs::Yes if !fits => "Yes, or no?".into(),
                // Said too early, or long after.
                _ if !heard_out || !fresh => ask.say.clone(),
                _ => {
                    self.port.tell(json!({"type": "heard", "ask": id, "text": words, "means": "allow"}));
                    self.silent().await;
                    self.port.answer(&id, json!({"choice": "allow"}));
                    return true;
                }
            };
            ask.ended = None;
            self.port.tell(json!({"type": "heard", "ask": id, "text": words, "means": "unclear"}));
            self.silent().await;
            self.say(more, "en", Whose::Ask(id));
            return true;
        };
        // A film that names one of them would have chosen it.
        if self.beside == Beside::Unknown && !question.labels.is_empty() {
            self.port.tell(json!({"type": "heard", "ask": id, "text": words, "means": "unclear"}));
            self.silent().await;
            self.say("I cannot tell what this computer plays, so please choose it on the screen.".into(), "en", Whose::Ask(id));
            return true;
        }
        let answer = match hears::choice(words, &question.labels) {
            Some(at) => json!({"labels": [question.labels[at]]}),
            None => json!({"other": words}),
        };
        ask.answers.push(answer);
        let answers = json!({"answers": ask.answers});
        let next = ask.questions.get(ask.answers.len()).map(words_of);
        if next.is_some() {
            ask.begun = None;
        }
        self.port.tell(json!({"type": "heard", "ask": id, "text": words, "means": "answer"}));
        self.silent().await;
        self.quiet = false;
        match next {
            Some(next) => self.say(next, "en", Whose::Ask(id)),
            None => self.port.answer(&id, answers),
        }
        true
    }

    // ── Remarks ─────────────────────────────────────────────────────────

    /// Nobody has the word and nothing else is to be said.
    fn free(&self) -> bool {
        self.line.is_empty() && self.sounds.is_none() && !self.held && self.live.is_empty() && !self.speech && !self.writes && self.asks.is_empty()
    }

    fn try_remark(&mut self) {
        let free = self.free();
        REMARKS.store(free && !self.no_remarks && !self.failed, Ordering::SeqCst);
        let now = Instant::now();
        self.remarks.retain(|(remark, _)| remark.until > now);
        if !free || self.remarks.is_empty() {
            return;
        }
        let at = self.remarks.iter().position(|(remark, _)| remark.answers).unwrap_or(0);
        let (remark, tell) = self.remarks.remove(at);
        if (remark.still)() {
            let language = crate::voice::aloud::detect(&remark.text).unwrap_or("en");
            self.say(remark.text, language, Whose::Remark(tell));
        }
    }

    // ── For the eye ─────────────────────────────────────────────────────

    fn levels(&mut self, seen: &mut usize) {
        let new: Vec<f64> = match &self.session {
            Some(session) => {
                let count = session.level_count();
                let new = count.saturating_sub(if count < *seen { 0 } else { *seen });
                *seen = count;
                session.levels(new).iter().map(|level| (f64::from(level.height) * 100.0).round() / 100.0).collect()
            }
            None => {
                *seen = 0;
                Vec::new()
            }
        };
        if self.settings.animation && (!new.is_empty() || self.sounds.is_some()) {
            self.port.tell(json!({"type": "levels", "levels": new, "voice": (f64::from(self.loud) * 100.0).round() / 100.0}));
        }
    }

    fn tell_state(&mut self) {
        let closed = self.session.is_none();
        let state = if self.muted {
            "muted"
        } else if self.opening && !closed && self.sounds.is_none() {
            "preparing"
        } else if !self.live.is_empty() || ((self.speech || self.cuts_in) && self.sounds.is_none()) {
            "hearing"
        } else if self.sounds.is_some() {
            "speaking"
        } else if self.port.works() {
            "thinking"
        } else if closed {
            "muted"
        } else {
            "listening"
        };
        if state != self.state {
            if !std::mem::replace(&mut self.ready, true) {
                says_ready(&self.own);
            }
            self.state = state;
            self.port.tell(json!({"type": "state", "state": state}));
        }
    }
}

fn full_stop(text: &str) -> String {
    match text.chars().last() {
        Some(last) if last.is_alphanumeric() => format!("{text}."),
        _ => text.to_string(),
    }
}

/// A question and what there is to choose from.
fn words_of(question: &Question) -> String {
    let labels = question.labels.iter().map(|label| label.trim_end_matches('.')).collect::<Vec<_>>();
    match labels.split_last() {
        None => question.say.clone(),
        Some((only, [])) => format!("{} {only}?", full_stop(&question.say)),
        Some((last, rest)) => format!("{} {}, or {last}?", full_stop(&question.say), rest.join(", ")),
    }
}
