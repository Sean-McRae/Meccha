//! Live text from a model that can only transcribe whole clips.
//!
//! The sound since the last good place to cut is transcribed again whenever
//! there is more of it, so the newest words always have everything before
//! them as context, and the words shown last may still improve. Once a
//! stretch ends in a pause it is closed: its text is final and its sound is
//! forgotten, which keeps the work and the memory small however long someone
//! talks.
//!
//! The text of a stretch is always taken from a pass that heard all of it.
//! When speech stops, a pass runs at once, so by the time the person asks for
//! the final text it is usually there already.
//!
//! [`Along`] is for a reader who wants each word as soon as it is said: more
//! passes, and each hears only the last seconds, so that it stays short. Such
//! words are a first version; a closed stretch is still heard whole.

use super::features::RATE;
use super::model::Error;
use super::vad::FRAME;
use super::{LiveText, Word};
use std::time::Instant;

/// Transcribes a clip, given which of its [`FRAME`]s hold speech. The words joined together are the text, spaces
/// included. The implementation may use the previous call to save work.
pub trait Listener {
    fn transcribe(&mut self, sound: &[f32], speech: &[bool]) -> Result<Vec<Word>, Error>;

    /// When each word of the last call was said, in seconds of its clip;
    /// empty where that is not known.
    fn times(&self) -> Vec<(f64, f64)> {
        Vec::new()
    }

    /// Whether to transcribe while the person is still speaking. If not,
    /// each stretch is transcribed once, when it is closed.
    fn live(&self) -> bool {
        true
    }

    /// These words are the best guess at what the next clip holds, better
    /// than the previous result.
    fn expect(&mut self, _words: &[Word]) {}

    /// Somebody reads along: use more of this machine.
    fn hurry(&mut self, _on: bool) {}
}

const fn frames(milliseconds: usize) -> usize {
    milliseconds * RATE / 1000 / FRAME
}

/// Above this the detector's probability counts as speech. Low on purpose:
/// taking noise for speech costs a little work, the reverse costs words.
pub const SPEECH: f32 = 0.3;
/// A gap this long after speech is worth a pass of its own.
const BREATH: usize = frames(250);
/// The same where somebody waits for an answer: the end of what was said is
/// heard while it is still open whether it is the end.
const SOON: usize = frames(130);
/// Sound kept on both sides of the detected speech; soft consonants at the
/// edges of words are easily missed.
const MARGIN: usize = frames(500);
/// The least new sound for another pass while someone is talking.
const STEP: usize = frames(400);
/// Less speech than this is not worth guessing at: from half a word the
/// model writes a wrong one.
const OPENING: usize = frames(800);
/// A stretch may be cut in a pause of `.1` once it is `.0` long; the longer
/// it is, the shorter the pause that will do.
const CUTS: [(usize, usize); 3] = [(frames(6_000), frames(1_000)), (frames(14_000), frames(500)), (frames(22_000), frames(200))];
/// Between two words a speaker rarely stops for so long.
const PAUSE: usize = frames(250);
/// Without any pause it is cut here, at its quietest moment.
const LONGEST: usize = frames(30_000);

/// How to read along. All in [`FRAME`]s.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Along {
    /// The least new sound for another pass, and the least speech for the
    /// first one.
    pub step: usize,
    pub opening: usize,
    /// A pass hears at most about `.0`; where that is reached, the next ones
    /// begin at a word about `.1` before the end.
    pub near: (usize, usize),
    /// Give the last word also where the clip may end in the middle of it.
    pub halves: bool,
    /// Do that by itself where a pass takes so many seconds on this machine:
    /// a word that is left out waits for a whole pass more.
    pub slow: f64,
}

impl Default for Along {
    fn default() -> Along {
        Along { step: frames(200), opening: frames(450), near: (frames(4_000), frames(2_000)), halves: false, slow: 0.9 }
    }
}

/// A word that ends so close to the end of a clip may go on after it, in
/// seconds.
const EDGE: f64 = 0.12;

impl<L: Listener + ?Sized> Listener for Box<L> {
    fn transcribe(&mut self, sound: &[f32], speech: &[bool]) -> Result<Vec<Word>, Error> {
        (**self).transcribe(sound, speech)
    }

    fn times(&self) -> Vec<(f64, f64)> {
        (**self).times()
    }

    fn live(&self) -> bool {
        (**self).live()
    }

    fn expect(&mut self, words: &[Word]) {
        (**self).expect(words)
    }

    fn hurry(&mut self, on: bool) {
        (**self).hurry(on)
    }
}

/// A word whose stretch is closed, and when it was said: from and to, in
/// seconds since the first sound.
#[derive(Clone, Debug, PartialEq)]
pub struct Timed {
    pub word: Word,
    pub from: f64,
    pub to: f64,
}

/// How much [`Dictation::take`] closes before it gives the words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Upto {
    /// Nothing more than is closed already.
    Closed,
    /// All that was said before the last pause.
    Pause,
    /// Everything.
    End,
}

pub struct Dictation<L> {
    pub listener: L,
    /// Somebody reads along.
    pub along: Option<Along>,
    /// The person waits for an answer after they have spoken, so what counts
    /// is how soon their last word is written, not the ones before it.
    pub answers: bool,
    /// The open stretch: its sound, and whether each [`FRAME`] is speech.
    sound: Vec<f32>,
    speech: Vec<bool>,
    /// Frames of the open stretch the last pass heard, and its words.
    heard: usize,
    words: Vec<Word>,
    /// When each of them was said, in seconds since the first sound; empty
    /// where that is not known.
    times: Vec<(f64, f64)>,
    /// The last pass heard only the end of the stretch: from this frame on
    /// (since the first sound), with this many words before it.
    near: Option<(usize, usize)>,
    /// Its last word was left out, for it may be only half of one.
    halved: bool,
    /// What a pass takes on this machine, in seconds.
    took: f64,
    /// Words of the last pass already shown as settled.
    settled: usize,
    /// Words of the stretches closed so far.
    closed: Vec<Timed>,
    /// Frames forgotten so far.
    gone: usize,
    shown: LiveText,
}

/// Words compare by their letters: capitals and punctuation may change.
fn letters(word: &Word) -> String {
    word.text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// How many words of `new` say what the first `count` words of `old` said:
/// the place in `new` with the fewest edits.
fn carried_over(old: &[Word], count: usize, new: &[Word]) -> usize {
    let new: Vec<String> = new.iter().map(letters).collect();
    let mut row: Vec<usize> = (0..=new.len()).collect();
    for word in old[..count].iter().map(letters) {
        let mut before = row[0];
        row[0] += 1;
        for (n, other) in new.iter().enumerate() {
            let change = before + usize::from(word != *other);
            before = row[n + 1];
            row[n + 1] = change.min(row[n] + 1).min(row[n + 1] + 1);
        }
    }
    // On a tie the later place: better to skip a word than to show it twice.
    (0..row.len()).rev().min_by_key(|n| row[*n]).unwrap_or(0)
}

/// Where a frame is, in seconds.
fn seconds(frame: usize) -> f64 {
    (frame * FRAME) as f64 / RATE as f64
}

fn joined(words: &[Word]) -> String {
    words.iter().map(|w| w.text.as_str()).collect()
}

impl<L: Listener> Dictation<L> {
    pub fn new(listener: L) -> Dictation<L> {
        Dictation {
            listener,
            along: None,
            answers: false,
            sound: Vec::new(),
            speech: Vec::new(),
            heard: 0,
            words: Vec::new(),
            times: Vec::new(),
            near: None,
            halved: false,
            took: 0.0,
            settled: 0,
            closed: Vec::new(),
            gone: 0,
            shown: LiveText::default(),
        }
    }

    /// Forgets all that was heard and not taken yet.
    pub fn drop_all(self) -> Dictation<L> {
        Dictation { along: self.along, answers: self.answers, took: self.took, gone: self.gone + self.speech.len(), ..Dictation::new(self.listener) }
    }

    /// Takes whole frames of sound with the detector's verdict on each.
    pub fn add(&mut self, sound: &[f32], speech: &[bool]) {
        debug_assert_eq!(sound.len(), speech.len() * FRAME);
        self.sound.extend_from_slice(sound);
        self.speech.extend_from_slice(speech);
        // Silence before anyone speaks is not part of the stretch.
        if self.first_speech().is_none() {
            self.forget(self.speech.len().saturating_sub(MARGIN));
        }
    }

    pub fn shown(&self) -> &LiveText {
        &self.shown
    }

    fn first_speech(&self) -> Option<usize> {
        self.speech.iter().position(|s| *s)
    }

    fn last_speech(&self) -> Option<usize> {
        self.speech.iter().rposition(|s| *s)
    }

    /// Drops the first `count` frames.
    fn forget(&mut self, count: usize) {
        self.sound.drain(..count * FRAME);
        self.speech.drain(..count);
        self.gone += count;
        self.heard = self.heard.saturating_sub(count);
    }

    /// Whether [`Self::shown`] holds all that was said.
    pub fn heard_all(&self) -> bool {
        self.up_to_date(self.speech.len())
    }

    /// A gap this long is worth a pass of its own.
    fn breath(&self) -> usize {
        if self.answers { SOON } else { BREATH }
    }

    /// The least new sound for another pass. A pass that runs when the last
    /// word is said has to end before that word is heard: where somebody
    /// waits for an answer, the machine rests for as long as it works.
    fn step(&self) -> usize {
        let step = self.along.map_or(STEP, |a| a.step);
        if self.answers { step.max((self.took * 2.0 * RATE as f64) as usize / FRAME) } else { step }
    }

    /// Whether the last pass heard everything said before `end`, and enough
    /// after it to be sure of the last word.
    fn up_to_date(&self, end: usize) -> bool {
        let last = self.speech[..end].iter().rposition(|s| *s);
        last.is_none_or(|last| self.heard >= end.min(last + 1 + self.breath()))
    }

    /// Does the most useful thing there is to do now, at most one pass over
    /// the sound. Returns whether [`Self::shown`] changed.
    pub fn work(&mut self) -> Result<bool, Error> {
        let Some(last) = self.last_speech() else { return Ok(false) };
        let gap = self.speech.len() - 1 - last;
        let before = self.shown.clone();
        let said = last + 1 - self.first_speech().unwrap_or(last);
        let opening = self.along.map_or(OPENING, |a| a.opening);
        let grown = said >= opening && self.speech.len() - self.heard >= self.step();
        let breath = self.breath();
        if let Some(cut) = self.cut() {
            self.close(cut)?;
        } else if self.listener.live() && !self.up_to_date(self.speech.len()) && (gap >= breath || grown) {
            let end = self.speech.len().min(last + 1 + MARGIN);
            match self.along {
                Some(along) => self.glance(end, along)?,
                None => self.pass(end)?,
            }
            self.show(gap >= breath);
        }
        Ok(self.shown != before)
    }

    /// The final words: whatever is still open is heard once more, whole.
    pub fn finish(&mut self) -> Result<Vec<Word>, Error> {
        let mut words: Vec<Word> = self.take(Upto::End)?.into_iter().map(|t| t.word).collect();
        if let Some(first) = words.first_mut() {
            first.text = first.text.trim_start().to_string();
        }
        Ok(words)
    }

    /// The words closed since the last call, with their times. Between calls
    /// only the open stretch is kept, so this can go on for hours.
    pub fn take(&mut self, upto: Upto) -> Result<Vec<Timed>, Error> {
        if upto != Upto::Closed {
            while let Some(cut) = self.cut() {
                self.close(cut)?;
            }
            let end = match upto {
                Upto::End => self.last_speech().map(|_| self.speech.len()),
                _ => self.pause(),
            };
            if let Some(end) = end {
                self.close(end)?;
            }
        }
        self.shown.settled.clear();
        Ok(std::mem::take(&mut self.closed))
    }

    /// Hears the open stretch as far as it goes: what is being said now. It
    /// may still change and comes again from [`Self::take`].
    pub fn open(&mut self) -> Result<String, Error> {
        if self.first_speech().is_some() && !self.up_to_date(self.speech.len()) {
            match self.along {
                Some(along) => self.glance(self.speech.len(), along)?,
                None => self.pass(self.speech.len())?,
            }
        }
        Ok(self.unfinished())
    }

    /// The open stretch as the last pass heard it.
    pub fn unfinished(&self) -> String {
        joined(&self.words).trim_start().to_string()
    }

    /// Until when the last word of the open stretch was said, in seconds
    /// since the first sound.
    pub fn upto(&self) -> Option<f64> {
        self.times.last().map(|t| t.1)
    }

    /// When the open stretch began to speak, in seconds since the first sound.
    pub fn since(&self) -> f64 {
        self.times.first().map_or_else(|| seconds(self.gone + self.first_speech().unwrap_or(0)), |t| t.0)
    }

    /// How long nobody has spoken since the open stretch, in seconds.
    pub fn rests(&self) -> f64 {
        self.last_speech().map_or(0.0, |last| seconds(self.speech.len() - 1 - last))
    }

    /// The middle of the last pause in the open stretch.
    fn pause(&self) -> Option<usize> {
        let first = self.first_speech()?;
        let mut quiet = 0;
        for at in (first..self.speech.len()).rev() {
            if !self.speech[at] {
                quiet += 1;
                continue;
            }
            if quiet >= PAUSE {
                return Some(at + 1 + quiet / 2);
            }
            quiet = 0;
        }
        None
    }

    /// Where the open stretch should be cut now, if anywhere.
    fn cut(&self) -> Option<usize> {
        let first = self.first_speech()?;
        // Never more than the model can hear at once, however far behind.
        let end = self.speech.len().min(first + LONGEST);
        for (length, pause) in CUTS {
            // The latest long enough pause that is over, or lasts until now.
            let mut quiet = 0;
            for at in (first..end).rev() {
                if !self.speech[at] {
                    quiet += 1;
                    continue;
                }
                if quiet >= pause && at + 1 - first >= length {
                    return Some(at + 1 + quiet / 2);
                }
                quiet = 0;
            }
        }
        if self.speech.len() - first < LONGEST {
            return None;
        }
        let power = |frame: usize| self.sound[frame * FRAME..(frame + 1) * FRAME].iter().map(|s| s * s).sum::<f32>();
        let late = first + LONGEST / 2..first + LONGEST - 1;
        late.min_by(|&a, &b| (power(a) + power(a + 1)).total_cmp(&(power(b) + power(b + 1)))).map(|at| at + 1)
    }

    /// Hears the whole open stretch up to `end`.
    fn pass(&mut self, end: usize) -> Result<(), Error> {
        if self.near.take().is_some() {
            self.listener.expect(&self.words);
        }
        let first = self.first_speech().unwrap_or(0).saturating_sub(MARGIN);
        self.hear(first, end, 0)
    }

    /// Hears only the last seconds before `end`; the words before stay.
    fn glance(&mut self, end: usize, along: Along) -> Result<(), Error> {
        let begins = self.first_speech().unwrap_or(0).saturating_sub(MARGIN);
        let from = self.near.map_or(begins, |n| n.0.saturating_sub(self.gone));
        if end.saturating_sub(from) > along.near.0 && self.times.len() == self.words.len() {
            // Between two words: at the longest gap of those that will do.
            let late = seconds(self.gone + end - along.near.1);
            let early = seconds(self.gone + from + (end - from).saturating_sub(along.near.0 * 3 / 4));
            let gap = |n: usize| self.times[n].0 - self.times[n - 1].1;
            let kept = self.near.map_or(0, |n| n.1);
            let fits = (kept + 1..self.words.len()).filter(|n| self.times[*n].0 > early && self.times[*n].0 <= late);
            if let Some(n) = fits.max_by(|a, b| gap(*a).total_cmp(&gap(*b))) {
                let middle = (self.times[n].0 + self.times[n - 1].1) / 2.0;
                let at = (middle * RATE as f64 / FRAME as f64).round() as usize;
                if at > self.gone + from && at < self.gone + end {
                    self.near = Some((at, n));
                    self.listener.expect(&self.words[n..]);
                }
            }
        }
        let (from, kept) = self.near.map_or((begins, 0), |n| (n.0 - self.gone, n.1));
        self.hear(from, end, kept)?;
        // Half a word is written as another one: it is shown when it is whole.
        let halves = along.halves || self.took >= along.slow;
        if !halves && self.speech[end - 1] && self.times.last().is_some_and(|t| t.1 > seconds(self.gone + end) - EDGE) && self.words.len() > self.settled {
            self.words.pop();
            self.times.pop();
            self.halved = true;
        }
        Ok(())
    }

    /// Hears from frame `first` to `end`; the first `kept` words were said
    /// before that and stay.
    fn hear(&mut self, first: usize, end: usize, kept: usize) -> Result<(), Error> {
        self.listener.hurry(self.along.is_some() || self.answers);
        let began = Instant::now();
        let new = self.listener.transcribe(&self.sound[first * FRAME..end * FRAME], &self.speech[first..end])?;
        let took = began.elapsed().as_secs_f64();
        self.took = if self.took == 0.0 { took } else { (self.took + took) / 2.0 };
        self.halved = false;
        let began = seconds(self.gone + first);
        let times = self.listener.times();
        // Times that do not belong to these words say nothing.
        let known = times.len() == new.len() && self.times.len() >= kept;
        self.times.truncate(if known { kept } else { 0 });
        self.times.extend(times.into_iter().filter(|_| known).map(|t| (began + t.0, began + t.1)));
        let words: Vec<Word> = self.words[..kept].iter().cloned().chain(new).collect();
        let old = std::mem::replace(&mut self.words, words);
        let open = &old[self.settled..];
        self.settled = carried_over(&old, self.settled, &self.words);
        // What two passes in a row agree on is settled, but never the newest
        // two words: they change most, once the model hears how it goes on.
        let agreed = open.iter().zip(&self.words[self.settled..]).take_while(|(a, b)| letters(a) == letters(b)).count();
        self.settle((self.settled + agreed).min(self.words.len().saturating_sub(2)));
        self.heard = end;
        Ok(())
    }

    fn settle(&mut self, upto: usize) {
        if upto > self.settled {
            let text = joined(&self.words[self.settled..upto]);
            let start = self.shown.settled.is_empty();
            self.shown.settled += if start { text.trim_start() } else { &text };
            self.settled = upto;
        }
    }

    fn show(&mut self, pause: bool) {
        if pause && self.words.last().is_some_and(|w| w.text.ends_with(['.', '?', '!', '。', '？', '！'])) {
            self.settle(self.words.len());
        }
        self.shown.changing = joined(&self.words[self.settled..]);
        if self.shown.settled.is_empty() {
            self.shown.changing = self.shown.changing.trim_start().to_string();
        }
    }

    /// Ends the open stretch at `cut`: its words are final.
    fn close(&mut self, cut: usize) -> Result<(), Error> {
        if self.near.is_some() || self.halved || self.heard > cut || !self.up_to_date(cut) {
            self.pass(cut)?;
        }
        self.settle(self.words.len());
        self.shown.changing.clear();
        let whole = (seconds(self.gone + self.first_speech().unwrap_or(0)), seconds(self.gone + cut));
        let times = std::mem::take(&mut self.times);
        let known = times.len() == self.words.len();
        for (n, word) in std::mem::take(&mut self.words).into_iter().enumerate() {
            let (from, to) = if known { times[n] } else { whole };
            self.closed.push(Timed { word, from, to });
        }
        self.settled = 0;
        self.heard = 0;
        self.forget(cut);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "Hears" one word per 512 samples of a constant value: the value is
    /// the word's number. The newest word of a clip is cut off and misheard.
    struct Numbers {
        passes: Vec<usize>,
        live: bool,
    }

    impl Listener for Numbers {
        fn transcribe(&mut self, sound: &[f32], speech: &[bool]) -> Result<Vec<Word>, Error> {
            assert_eq!(speech.len(), sound.len() / FRAME);
            self.passes.push(sound.len() / FRAME);
            let mut words: Vec<Word> = Vec::new();
            let mut last = 0.0;
            for frame in sound.chunks(FRAME) {
                if frame[0] != 0.0 && frame[0] != last {
                    words.push(Word { text: format!(" w{}", frame[0]), confidence: None });
                }
                last = frame[0];
            }
            if last != 0.0 {
                if let Some(word) = words.last_mut() {
                    word.text = " um".into();
                }
            }
            Ok(words)
        }

        fn live(&self) -> bool {
            self.live
        }
    }

    /// The same with the time of each word.
    struct Clocked(Numbers, Vec<(f64, f64)>);

    impl Listener for Clocked {
        fn transcribe(&mut self, sound: &[f32], speech: &[bool]) -> Result<Vec<Word>, Error> {
            let mut last = 0.0;
            self.1.clear();
            for (n, frame) in sound.chunks(FRAME).enumerate() {
                if frame[0] != 0.0 && frame[0] != last {
                    self.1.push((n as f64 * 0.032, n as f64 * 0.032 + 0.3));
                }
                last = frame[0];
            }
            self.0.transcribe(sound, speech)
        }
        fn times(&self) -> Vec<(f64, f64)> {
            self.1.clone()
        }
        fn live(&self) -> bool {
            self.0.live
        }
    }

    /// Speaks `words` of ten frames each, with a pause of `pause` frames
    /// after every `group` words, in pieces of `step` frames.
    fn dictate(words: usize, group: usize, pause: usize, step: usize, live: bool) -> (String, Vec<LiveText>, Vec<usize>) {
        let mut frames: Vec<f32> = vec![0.0; 40];
        for n in 0..words {
            frames.extend([(n + 1) as f32; 10]);
            if (n + 1) % group == 0 {
                frames.extend(std::iter::repeat_n(0.0, pause));
            }
        }
        frames.extend([0.0; 8]);
        let mut dictation = Dictation::new(Numbers { passes: Vec::new(), live });
        let mut shown = Vec::new();
        for part in frames.chunks(step) {
            let sound: Vec<f32> = part.iter().flat_map(|v| [*v; FRAME]).collect();
            dictation.add(&sound, &part.iter().map(|v| *v != 0.0).collect::<Vec<_>>());
            if dictation.work().unwrap() {
                shown.push(dictation.shown().clone());
            }
        }
        let text = joined(&dictation.finish().unwrap());
        (text, shown, dictation.listener.passes)
    }

    fn numbers(words: usize) -> String {
        (1..=words).map(|n| format!(" w{n}")).collect::<String>().trim_start().to_string()
    }

    #[test]
    fn no_word_is_lost_whatever_the_pauses_and_the_speed() {
        for (group, pause) in [(5, 4), (20, 12), (30, 40), (7, 200)] {
            for step in [1, 13, 160, 2000] {
                let (text, shown, passes) = dictate(300, group, pause, step, true);
                assert_eq!(text, numbers(300), "group {group}, pause {pause}, step {step}");
                assert!(passes.iter().all(|p| *p <= LONGEST + 2 * MARGIN + 1), "a clip of {:?} frames", passes.iter().max());
                for pair in shown.windows(2) {
                    assert!(pair[1].settled.starts_with(&pair[0].settled), "{pair:?}");
                }
            }
        }
    }

    #[test]
    fn a_stretch_followed_by_silence_is_not_heard_again_at_the_end() {
        let (text, _, passes) = dictate(20, 20, 30, 5, true);
        assert_eq!(text, numbers(20));
        let (_, _, without_pause) = dictate(20, 20, 0, 5, true);
        assert!(passes.len() <= without_pause.len() + 1, "{passes:?} {without_pause:?}");
    }

    /// Taken again and again while it goes on, nothing is said twice, nothing
    /// is lost, and each word comes with its own time.
    #[test]
    fn taken_on_the_way_every_word_comes_once_and_at_its_time() {
        for every in [40, 97, 700] {
            let mut frames: Vec<f32> = vec![0.0; 40];
            let mut starts = Vec::new();
            for n in 0..200 {
                starts.push(frames.len() as f64 * 0.032);
                frames.extend([(n + 1) as f32; 10]);
                if n % 6 == 5 {
                    frames.extend([0.0; 12]);
                }
            }
            frames.extend([0.0; 8]);
            let mut dictation = Dictation::new(Clocked(Numbers { passes: Vec::new(), live: false }, Vec::new()));
            let mut all = Vec::new();
            for part in frames.chunks(every) {
                let sound: Vec<f32> = part.iter().flat_map(|v| [*v; FRAME]).collect();
                dictation.add(&sound, &part.iter().map(|v| *v != 0.0).collect::<Vec<_>>());
                dictation.work().unwrap();
                all.extend(dictation.take(Upto::Pause).unwrap());
                dictation.open().unwrap();
                assert!(dictation.sound.len() <= (LONGEST + every + 2 * MARGIN) * FRAME);
            }
            all.extend(dictation.take(Upto::End).unwrap());
            let text: String = all.iter().map(|t| t.word.text.as_str()).collect();
            assert_eq!(text.trim_start(), numbers(200), "every {every}");
            for (word, start) in all.iter().zip(&starts) {
                assert!((word.from - start).abs() < 0.001, "{word:?} was said at {start}");
            }
        }
    }

    /// Read along, each word is there soon after it was said, never as half
    /// of one, from passes that stay short; and the closed text is the same.
    #[test]
    fn read_along_words_come_at_once_and_none_is_lost() {
        let along = Along::default();
        for (group, pause) in [(30, 40), (40, 12), (9, 40)] {
            let mut frames: Vec<f32> = vec![0.0; 40];
            let mut ends = Vec::new();
            for n in 0..300 {
                frames.extend([(n + 1) as f32; 10]);
                ends.push(frames.len());
                if (n + 1) % group == 0 {
                    frames.extend(std::iter::repeat_n(0.0, pause));
                }
            }
            frames.extend([0.0; 20]);
            let mut dictation = Dictation::new(Clocked(Numbers { passes: Vec::new(), live: true }, Vec::new()));
            dictation.along = Some(along);
            let (mut all, mut seen, mut most, mut near) = (String::new(), 0, 0, 0);
            for (at, value) in frames.iter().enumerate() {
                dictation.add(&[*value; FRAME], &[*value != 0.0]);
                let passes = dictation.listener.0.passes.len();
                dictation.work().unwrap();
                all.extend(dictation.take(Upto::Closed).unwrap().iter().map(|t| t.word.text.clone()));
                let text = format!("{all} {}", dictation.unfinished());
                assert!(!text.contains("um"), "half a word: {text}");
                if dictation.near.is_some() {
                    near += 1;
                    assert!(dictation.listener.0.passes[passes..].iter().all(|p| *p <= along.near.0 + along.step + pause), "{:?}", &dictation.listener.0.passes[passes..]);
                }
                let words: Vec<&str> = text.split_whitespace().collect();
                assert_eq!(words, numbers(words.len()).split_whitespace().collect::<Vec<_>>());
                while seen < words.len() {
                    most = most.max(at - ends[seen]);
                    seen += 1;
                }
            }
            all.extend(dictation.take(Upto::End).unwrap().iter().map(|t| t.word.text.clone()));
            assert_eq!(all.trim_start(), numbers(300));
            assert!(near > 50, "long stretches are not heard whole each time");
            assert!(most <= along.step + 8, "a word came {most} frames after its end");
        }
    }

    /// Where a pass takes long the newest word is shown at once, although it
    /// may be only half of one.
    #[test]
    fn a_slow_machine_shows_the_newest_word_at_once() {
        let shown = |slow: f64| {
            let mut dictation = Dictation::new(Clocked(Numbers { passes: Vec::new(), live: true }, Vec::new()));
            dictation.along = Some(Along { slow, ..Along::default() });
            let mut half = false;
            for n in 0..40 {
                for _ in 0..10 {
                    dictation.add(&[(n + 1) as f32; FRAME], &[true]);
                    dictation.work().unwrap();
                    half |= dictation.unfinished().contains("um");
                }
            }
            half
        };
        assert!(shown(0.0) && !shown(f64::INFINITY));
    }

    /// Where somebody waits for an answer the last word is heard after a
    /// shorter gap, and a slow machine is free when it is said.
    #[test]
    fn who_waits_for_an_answer_is_heard_to_the_end_sooner() {
        let heard_after = |answers: bool| {
            let mut dictation = Dictation::new(Numbers { passes: Vec::new(), live: true });
            dictation.answers = answers;
            dictation.add(&[1.0; 30 * FRAME], &[true; 30]);
            dictation.work().unwrap();
            dictation.add(&[2.0; 5 * FRAME], &[true; 5]);
            (1..40)
                .find(|_| {
                    dictation.add(&[0.0; FRAME], &[false]);
                    dictation.work().unwrap();
                    dictation.heard_all()
                })
                .unwrap()
        };
        assert_eq!((heard_after(false), heard_after(true)), (BREATH, SOON));
        let mut dictation = Dictation::new(Numbers { passes: Vec::new(), live: true });
        dictation.answers = true;
        assert!(dictation.drop_all().answers, "also after something was played");

        // After a pass of a second it rests for one.
        let passes = |took: f64| {
            let mut dictation = Dictation::new(Numbers { passes: Vec::new(), live: true });
            dictation.answers = true;
            for n in 0..300 {
                dictation.took = took;
                dictation.add(&[(n / 10 + 1) as f32; FRAME], &[true]);
                dictation.work().unwrap();
            }
            dictation.listener.passes.len()
        };
        assert!(passes(1.0) <= 6 && passes(0.0) > 15, "{} and {}", passes(1.0), passes(0.0));
    }

    #[test]
    fn without_live_text_each_stretch_is_heard_once() {
        let (text, _, passes) = dictate(300, 25, 40, 5, false);
        assert_eq!(text, numbers(300));
        assert!(passes.iter().sum::<usize>() < 300 * 10 + 13 * 40 + 60, "{passes:?}");
    }

    #[test]
    fn silence_costs_nothing_and_says_nothing() {
        let mut dictation = Dictation::new(Numbers { passes: Vec::new(), live: true });
        for _ in 0..100 {
            dictation.add(&vec![0.0; 50 * FRAME], &[false; 50]);
            assert!(!dictation.work().unwrap());
        }
        assert!(dictation.sound.len() <= MARGIN * FRAME);
        assert_eq!(dictation.finish().unwrap(), []);
        assert!(dictation.listener.passes.is_empty());
    }

    #[test]
    fn settled_words_are_found_again_when_the_text_before_them_changes() {
        let words = |text: &str| text.split(' ').map(|w| Word { text: format!(" {w}"), confidence: None }).collect::<Vec<_>>();
        assert_eq!(carried_over(&words("so we can now go"), 3, &words("So, we cannot go home")), 3);
        assert_eq!(carried_over(&words("one two three"), 2, &words("one two three four")), 2);
        assert_eq!(carried_over(&words("one"), 0, &words("one two")), 0);
    }
}
