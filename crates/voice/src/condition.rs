//! The microphone's condition: what is wrong with the sound, said while the
//! person can still do something about it.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::capture::Heard;
use super::sound::{decibels, FULL};
use super::{Notice, NoticeKind, LEVELS_PER_SECOND};

/// Only digital zeros for this long: no real microphone is that quiet.
const SILENT: usize = 2 * LEVELS_PER_SECOND;
/// Levels of speech looked at for loudness.
const RECENT: usize = 2 * LEVELS_PER_SECOND;
/// Speech below this gets lost in the noise of ordinary microphones.
const QUIET: f32 = -52.0;
/// This many clipped levels among the recent ones is no single bump.
const CLIPPED: usize = 5;
/// How long a one-time event stays worth showing.
const SHOWN: Duration = Duration::from_secs(6);
/// Sound that arrives late catches up within this.
const WINDOW: Duration = Duration::from_secs(10);
const LOST: Duration = Duration::from_millis(500);

pub struct Condition {
    name: String,
    muted: bool,
    paused: bool,
    zeros: usize,
    /// Loudness and clipping of the newest levels with speech.
    recent: VecDeque<(f32, bool)>,
    too_quiet: bool,
    moved: Option<Instant>,
    lost: Option<Instant>,
    /// Since when `heard` counts, to compare the sound with the clock.
    since: Option<Instant>,
    heard: Duration,
    shown: Option<Notice>,
}

impl Condition {
    pub fn new(name: &str) -> Condition {
        Condition {
            name: name.into(),
            muted: false,
            paused: false,
            zeros: 0,
            recent: VecDeque::new(),
            too_quiet: false,
            moved: None,
            lost: None,
            since: None,
            heard: Duration::ZERO,
            shown: None,
        }
    }

    pub fn happened(&mut self, what: &Heard, now: Instant) {
        match what {
            Heard::Muted(muted) => self.muted = *muted,
            Heard::Paused(paused) => self.paused = *paused,
            Heard::Moved(name) => {
                self.name = name.clone();
                self.moved = Some(now);
                self.recent.clear();
            }
            Heard::Sound(_) | Heard::Nothing => return,
        }
        // The sound has a gap here that everyone knows about.
        self.since = None;
    }

    /// One level's worth of sound.
    pub fn hear(&mut self, sound: &[f32], speech: bool, now: Instant) {
        self.zeros = if sound.iter().all(|s| s.abs() < 1e-6) { self.zeros + 1 } else { 0 };
        if speech {
            self.recent.push_back((decibels(sound), sound.iter().any(|s| s.abs() >= FULL)));
            if self.recent.len() > RECENT {
                self.recent.pop_front();
            }
        }
        let since = *self.since.get_or_insert(now);
        self.heard += Duration::from_secs(1) / LEVELS_PER_SECOND as u32;
        if now - since >= WINDOW {
            if now - since > self.heard + LOST {
                self.lost = Some(now);
            }
            self.since = None;
        }
        if self.since.is_none() {
            self.heard = Duration::ZERO;
        }
    }

    /// The notice to show now, when it is another one than before.
    pub fn change(&mut self, now: Instant) -> Option<Option<Notice>> {
        let notice = self.notice(now);
        (notice != self.shown).then(|| {
            self.shown = notice.clone();
            notice
        })
    }

    fn notice(&mut self, now: Instant) -> Option<Notice> {
        let say = |kind, message: String| Some(Notice { kind, message });
        let name = &self.name;
        let fresh = |at: Option<Instant>| at.is_some_and(|at| now - at < SHOWN);
        if self.muted {
            return say(NoticeKind::Silent, format!("{name} is muted · unmute it in the system's sound settings"));
        }
        if self.paused {
            return say(NoticeKind::Silent, format!("The system paused {name} · it may be in use elsewhere"));
        }
        if self.zeros >= SILENT {
            let fix = if cfg!(target_os = "macos") {
                "allow your terminal under System Settings, Privacy & Security, Microphone, and check its mute switch"
            } else {
                "check its mute switch, and that the system lets apps use the microphone"
            };
            return say(NoticeKind::Silent, format!("{name} sends only silence · {fix}"));
        }
        if fresh(self.moved) {
            return say(NoticeKind::MicrophoneChanged, format!("Now listening through {name}"));
        }
        if self.recent.iter().filter(|(_, clipped)| *clipped).count() >= CLIPPED {
            return say(NoticeKind::Clipping, format!("{name} is too loud and cuts off · lower its input level or move back"));
        }
        if self.recent.len() == RECENT {
            // Loudness of the louder half: pauses between words do not count.
            let mut loud: Vec<f32> = self.recent.iter().map(|(level, _)| *level).collect();
            loud.sort_by(f32::total_cmp);
            let loud = loud[RECENT * 3 / 4];
            // Some room before taking it back, or the notice would flicker.
            self.too_quiet = loud < if self.too_quiet { QUIET + 5.0 } else { QUIET };
        }
        if self.too_quiet {
            return say(NoticeKind::TooQuiet, format!("{name} is very quiet · raise its input level or move closer"));
        }
        if fresh(self.lost) {
            return say(NoticeKind::SoundLost, "Some sound was lost before it reached Meccha · check the text for gaps".into());
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::super::sound::LEVEL;
    use super::*;

    /// Plays `seconds` at one amplitude; returns the notices that came up.
    fn play(condition: &mut Condition, clock: &mut Instant, seconds: f32, height: f32, speech: bool) -> Vec<Option<NoticeKind>> {
        let sound: Vec<f32> = (0..LEVEL).map(|i| if i % 2 == 0 { height } else { -height }).collect();
        let mut seen = Vec::new();
        for _ in 0..(seconds * LEVELS_PER_SECOND as f32) as usize {
            *clock += Duration::from_millis(20);
            condition.hear(&sound, speech, *clock);
            seen.extend(condition.change(*clock).map(|n| n.map(|n| n.kind)));
        }
        seen
    }

    #[test]
    fn ordinary_speech_and_quiet_rooms_need_no_notice() {
        let (mut c, mut now) = (Condition::new("Mic"), Instant::now());
        for _ in 0..4 {
            assert_eq!(play(&mut c, &mut now, 4.0, 0.05, true), []);
            assert_eq!(play(&mut c, &mut now, 4.0, 0.0005, false), []);
        }
    }

    #[test]
    fn each_problem_is_told_once_and_taken_back() {
        let (mut c, mut now) = (Condition::new("Mic"), Instant::now());
        assert_eq!(play(&mut c, &mut now, 5.0, 0.0, false), [Some(NoticeKind::Silent)]);
        assert_eq!(play(&mut c, &mut now, 3.0, 0.05, true), [None]);
        assert_eq!(play(&mut c, &mut now, 3.0, 1.0, true), [Some(NoticeKind::Clipping)]);
        assert_eq!(play(&mut c, &mut now, 5.0, 0.05, true), [None]);
        assert_eq!(play(&mut c, &mut now, 5.0, 0.0008, true), [Some(NoticeKind::TooQuiet)]);
        assert_eq!(play(&mut c, &mut now, 5.0, 0.05, true), [None]);
    }

    #[test]
    fn a_muted_or_replaced_microphone_is_named() {
        let (mut c, mut now) = (Condition::new("Mic"), Instant::now());
        c.happened(&Heard::Muted(true), now);
        assert!(c.change(now).unwrap().unwrap().message.starts_with("Mic is muted"));
        c.happened(&Heard::Muted(false), now);
        c.happened(&Heard::Moved("Headset".into()), now);
        assert_eq!(c.change(now).unwrap().unwrap().message, "Now listening through Headset");
        assert_eq!(play(&mut c, &mut now, 8.0, 0.05, true), [None]);
    }

    #[test]
    fn missing_sound_is_noticed_and_late_sound_is_not() {
        let (mut c, mut now) = (Condition::new("Mic"), Instant::now());
        play(&mut c, &mut now, 5.0, 0.05, true);
        // Two seconds late, then all at once.
        now += Duration::from_secs(2);
        for _ in 0..100 {
            c.hear(&[0.05; LEVEL], true, now);
        }
        assert_eq!(play(&mut c, &mut now, 12.0, 0.05, true), []);
        // Two seconds that never come.
        now += Duration::from_secs(2);
        assert_eq!(play(&mut c, &mut now, 12.0, 0.05, true)[0], Some(NoticeKind::SoundLost));
    }
}
