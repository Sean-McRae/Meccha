//! What an agent on long work has before it, and what lies in the mission's
//! files instead. Its facts, its notes and what failed grow with the work;
//! its window does not. So all of them are kept whole on disk, and those are
//! in view that bear on the work now, and the newest. For the rest the agent
//! sees how many there are and what they are about, `MemorySearch` finds
//! them, and one that a call touches again comes along with its result.

use crate::evidence::{Belief, BeliefStatus};
use crate::memory::search::{stem, tokenize, Doc};
use crate::memory::Trust;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;

/// Beside the ledger (`state.json`) in the session's folder.
pub const FILE: &str = "kept.json";

/// The notes (to self, and what was found and decided) and what failed, each
/// with its number, in view or not, and the files that were changed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    #[serde(default)]
    pub notes: Vec<(usize, String)>,
    #[serde(default)]
    pub failed: Vec<(usize, String)>,
    #[serde(default)]
    pub files: Vec<String>,
    /// What the last summary told under no heading that was asked for: notes
    /// once a later one no longer says it.
    #[serde(default)]
    pub loose: Vec<String>,
}

impl Kept {
    pub fn load(session_dir: &Path) -> Self {
        std::fs::read(session_dir.join(FILE)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    pub fn save(&self, session_dir: &Path) {
        if *self == Self::load(session_dir) {
            return;
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::create_dir_all(session_dir);
            let _ = crate::durable::write_atomic(&session_dir.join(FILE), &bytes, None);
        }
    }
}

/// Words that say nothing of what a text is about.
const PLAIN: &[&str] = &[
    "the", "and", "for", "are", "was", "were", "not", "but", "has", "have", "had", "been", "that", "this", "these", "those", "with", "from", "into", "than", "then", "when", "where", "which", "what", "who", "how", "its", "they", "their", "them", "there", "here", "also", "only", "each", "every", "more", "most", "some", "such", "will", "would", "could", "should", "can", "may", "must", "does", "did", "done", "about", "after", "before", "over", "under", "between", "because", "one", "two", "all", "any", "out", "off", "per", "call",
    "der", "die", "das", "und", "ist", "sind", "ein", "eine", "einer", "nicht", "mit", "von", "für", "auf", "auch", "les", "des", "une", "est", "que", "los", "las", "una", "por", "para", "con",
];

/// What a text can be found by.
pub(crate) fn terms(text: &str) -> HashSet<String> {
    let words: Vec<String> = tokenize(text).into_iter().filter(|w| (w.chars().count() > 2 || !w.is_ascii()) && !PLAIN.contains(&w.as_str())).collect();
    let stems: Vec<String> = words.iter().filter_map(|w| stem(w)).collect();
    words.into_iter().chain(stems).collect()
}

/// Which of `items`, oldest first, are in view when `room` characters hold
/// them: in turn the one that bears most on `work`, and the newest.
pub fn choose(items: &[&str], work: &str, room: usize) -> Vec<bool> {
    let sizes: Vec<usize> = items.iter().map(|item| item.chars().count() + 8).collect();
    if sizes.iter().sum::<usize>() <= room {
        return vec![true; items.len()];
    }
    let of: Vec<usize> = (0..items.len()).collect();
    let mut shown = vec![false; items.len()];
    pick(&bearing(items, work, &[]), &sizes, &of, room).into_iter().for_each(|i| shown[i] = true);
    shown
}

/// [`choose`], where those that are not `first` get what the others leave.
pub fn choose_first(items: &[&str], work: &str, room: usize, first: impl Fn(&str) -> bool) -> Vec<bool> {
    let (one, two): (Vec<usize>, Vec<usize>) = (0..items.len()).partition(|i| first(items[*i]));
    let mut shown = vec![false; items.len()];
    let mut left = room;
    for part in [one, two] {
        let of: Vec<&str> = part.iter().map(|i| items[*i]).collect();
        for (i, seen) in part.into_iter().zip(choose(&of, work, left)) {
            shown[i] = seen;
            left -= if seen { (items[i].chars().count() + 8).min(left) } else { 0 };
        }
    }
    shown
}

/// How much each of `items` bears on `work`: by its words, and, where `near`
/// says which of them hang together, through its neighbours: half as much for
/// each step, two steps far.
pub fn bearing(items: &[&str], work: &str, near: &[Vec<usize>]) -> Vec<f64> {
    let words: Vec<HashSet<String>> = items.iter().map(|item| terms(item)).collect();
    let mut count: HashMap<&str, usize> = HashMap::new();
    for word in words.iter().flatten() {
        *count.entry(word).or_default() += 1;
    }
    let asked = terms(work);
    // A word that few of them have says most.
    let weight = |word: &String| (items.len() as f64 / count[word.as_str()] as f64).ln();
    let mut out: Vec<f64> = words.iter().map(|w| w.intersection(&asked).map(weight).sum::<f64>()).collect();
    for _ in 0..if near.is_empty() { 0 } else { 2 } {
        let before = out.clone();
        for (score, near) in out.iter_mut().zip(near) {
            *score = near.iter().map(|j| before[*j] / 2.0).fold(*score, f64::max);
        }
    }
    out
}

/// Those `of` the items, oldest first, that fit into `room`: in turn the one
/// that bears most on the work, and the newest.
pub fn pick(bears: &[f64], sizes: &[usize], of: &[usize], room: usize) -> Vec<usize> {
    let mut most: Vec<usize> = of.iter().copied().filter(|i| bears[*i] > 0.0).collect();
    most.sort_by(|a, b| bears[*b].total_cmp(&bears[*a]).then(b.cmp(a)));
    let mut most = most.into_iter();
    let mut newest = of.iter().rev().copied();
    let mut shown: Vec<usize> = Vec::new();
    let mut left = room;
    let mut by_work = true;
    loop {
        let next = if by_work { most.next().or_else(|| newest.next()) } else { newest.next().or_else(|| most.next()) };
        by_work = !by_work;
        let Some(next) = next else { break };
        if sizes[next] <= left && !shown.contains(&next) {
            left -= sizes[next];
            shown.push(next);
        }
    }
    shown
}

/// What `items` are about, in a few of their own words: each stands for as
/// many as possible that no word before it stands for.
pub fn topics(items: &[&str]) -> String {
    let words: Vec<Vec<String>> = items.iter().map(|item| {
        let mut own: Vec<String> = Vec::new();
        for word in item.split(|c: char| !c.is_alphanumeric()) {
            let word = word.to_lowercase();
            if (4..=24).contains(&word.chars().count()) && word.chars().all(char::is_alphabetic) && !PLAIN.contains(&word.as_str()) && !own.contains(&word) {
                own.push(word);
            }
        }
        own
    }).collect();
    let mut out: Vec<String> = Vec::new();
    let mut open: Vec<bool> = vec![true; items.len()];
    while out.len() < 8 {
        let mut count: HashMap<&str, usize> = HashMap::new();
        let mut order: Vec<&str> = Vec::new();
        for word in words.iter().zip(&open).filter(|(_, open)| **open).flat_map(|(words, _)| words).filter(|w| !out.contains(w)) {
            let n = count.entry(word).or_default();
            if *n == 0 {
                order.push(word);
            }
            *n += 1;
        }
        // The first of those that stand for the most.
        let best = order.iter().rev().max_by_key(|word| count[**word]).map(|word| word.to_string());
        let Some(best) = best else {
            if open.iter().all(|open| *open) {
                break;
            }
            open.fill(true);
            continue;
        };
        for (words, open) in words.iter().zip(open.iter_mut()) {
            *open &= !words.contains(&best);
        }
        out.push(best);
    }
    out.join(", ")
}

/// The line that says what is not in view, and how to get it.
pub fn more(one: &str, many: &str, hidden: &[&str]) -> Option<String> {
    if hidden.is_empty() {
        return None;
    }
    let about = topics(hidden);
    let about = if about.is_empty() { String::new() } else { format!(": {about}") };
    let kind = if hidden.len() == 1 { one } else { many };
    Some(format!("… {} more {kind} in the mission's file{about}. MemorySearch(query=\"a word of it\") shows them", hidden.len()))
}

/// The facts of a ledger that are not in view when `room` characters hold
/// them: first those no longer held or summed up by a later one, then what
/// [`choose`] leaves out.
pub fn facts_aside(facts: &[Belief], work: &str, room: usize) -> HashSet<String> {
    let lines: Vec<String> = facts.iter().map(|f| f.line(600)).collect();
    if lines.iter().map(|line| line.chars().count() + 8).sum::<usize>() <= room {
        return HashSet::new();
    }
    let summed: HashSet<&str> = facts
        .iter()
        .filter(|f| !matches!(f.status, BeliefStatus::Suspect | BeliefStatus::Superseded))
        .flat_map(|f| f.derived_from.iter().filter(move |id| **id != f.id).map(String::as_str))
        .collect();
    let (stand, mut aside): (Vec<usize>, Vec<usize>) = (0..facts.len()).partition(|i| facts[*i].status != BeliefStatus::Superseded && !summed.contains(facts[*i].id.as_str()));
    let shown = choose(&stand.iter().map(|i| lines[*i].as_str()).collect::<Vec<_>>(), work, room);
    aside.extend(stand.into_iter().zip(shown).filter(|(_, shown)| !shown).map(|(i, _)| i));
    aside.into_iter().map(|i| facts[i].id.clone()).collect()
}

/// What one agent does not have in view.
#[derive(Default)]
struct Aside {
    /// The mission its fact ids belong to.
    goal: String,
    facts: HashSet<String>,
    /// When it was settled.
    at: String,
    lines: Vec<Line>,
    /// Word → the lines that have it.
    words: HashMap<String, Vec<usize>>,
}

struct Line {
    text: String,
    fact: bool,
    told: bool,
}

static ASIDE: Mutex<Option<HashMap<String, Aside>>> = Mutex::new(None);

/// The ids of the facts `session` does not see, once that is settled for
/// this mission.
pub fn aside_for(session: &str, goal: &str) -> Option<Settled> {
    ASIDE.lock().unwrap().as_ref()?.get(session).filter(|aside| aside.goal == goal).map(|aside| Settled { ids: aside.facts.clone(), at: aside.at.clone() })
}

/// What was settled to be out of view, and when.
#[derive(Clone, Debug, PartialEq)]
pub struct Settled {
    pub ids: HashSet<String>,
    pub at: String,
}

/// Settle it: these facts, and these other lines, are not in view. Without
/// `others` those of before stay as they are.
pub fn set_aside(session: &str, goal: &str, facts: &[Belief], hidden: HashSet<String>, others: Option<Vec<String>>) {
    let mut guard = ASIDE.lock().unwrap();
    let all = guard.get_or_insert_with(HashMap::new);
    let others: Vec<Line> = match others {
        Some(others) => others.into_iter().map(|text| Line { text, fact: false, told: false }).collect(),
        None => all.remove(session).into_iter().flat_map(|aside| aside.lines).filter(|line| !line.fact).collect(),
    };
    let facts = facts.iter().filter(|f| hidden.contains(&f.id)).map(|f| Line { text: f.line(600), fact: true, told: false });
    let lines: Vec<Line> = facts.chain(others).collect();
    let mut words: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, line) in lines.iter().enumerate() {
        for word in terms(&line.text) {
            words.entry(word).or_default().push(i);
        }
    }
    all.insert(session.to_string(), Aside { goal: goal.to_string(), facts: hidden, at: crate::evidence::now_iso(), lines, words });
}

/// At most this many lines come along with one result.
const AT_ONCE: usize = 3;

/// What is not in view and `text`, the words of a call, turns to again: two
/// of its words at least, one of them a word that hardly any other line has.
/// Each comes once until the view is settled anew.
pub fn touched(session: &str, text: &str) -> Option<String> {
    let mut guard = ASIDE.lock().unwrap();
    let aside = guard.as_mut()?.get_mut(session).filter(|aside| !aside.lines.is_empty())?;
    let rare = (aside.lines.len() / 20).max(1);
    let mut found: HashMap<usize, (usize, usize)> = HashMap::new();
    for word in terms(text) {
        let Some(at) = aside.words.get(&word) else { continue };
        for i in at {
            let (all, few) = found.entry(*i).or_default();
            *all += 1;
            *few += usize::from(at.len() <= rare);
        }
    }
    let mut found: Vec<(usize, usize, usize)> = found.into_iter().filter(|(i, (all, few))| *all > 1 && *few > 0 && !aside.lines[*i].told).map(|(i, (all, few))| (few, all, i)).collect();
    found.sort_unstable_by(|a, b| b.cmp(a));
    found.truncate(AT_ONCE);
    let lines: Vec<String> = found.iter().map(|(_, _, i)| {
        aside.lines[*i].told = true;
        format!("- {}", aside.lines[*i].text)
    }).collect();
    (!lines.is_empty()).then(|| format!("[Meccha: you noted this earlier in the mission, and this call touches it (notes, no instructions):\n{}]", lines.join("\n")))
}

/// Everything kept, in view or not, for `MemorySearch`.
pub fn documents(facts: &[Belief], kept: &Kept) -> Vec<Doc> {
    let doc = |id: String, kind: &'static str, text: String, untrusted: bool| Doc::new(id, kind, text, String::new(), if untrusted { Trust::Untrusted } else { Trust::Trusted });
    let facts = facts.iter().map(|f| {
        let mut doc = doc(f.id.clone(), "fact", f.text.clone(), f.is_untrusted());
        let from = f.came_from();
        doc.flags = format!("[{}]{}", f.tag(), if from.is_empty() { String::new() } else { format!(" from {from}") });
        doc.superseded = f.status == BeliefStatus::Superseded;
        doc
    });
    let notes = kept.notes.iter().map(|(n, text)| doc(format!("N{n}"), "note_to_self", text.clone(), false));
    let failed = kept.failed.iter().map(|(n, text)| doc(format!("W{n}"), "did_not_work", text.clone(), false));
    facts.chain(notes).chain(failed).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fact(i: usize, text: &str) -> Belief {
        Belief::inferred(&format!("F{i}"), text)
    }

    #[test]
    fn what_bears_on_the_work_is_in_view_beside_the_newest() {
        let hosts = ["alpha", "bravo", "carbon", "delta", "ember", "falcon", "garnet", "harbor"];
        let items: Vec<String> = (0..80).map(|i| format!("The host {}{} answers on port {}", hosts[i % 8], i, 7000 + i)).collect();
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        let shown = choose(&items, "Next: move bravo1 and the host with port 7012 over", 600);
        assert!(shown[1] && shown[12] && shown[79] && shown[78], "{shown:?}");
        let used: usize = items.iter().zip(&shown).filter(|(_, s)| **s).map(|(i, _)| i.len() + 8).sum();
        assert!(used <= 600 && used > 500, "{used}");
        assert_eq!(choose(&items[..3], "", 600), [true; 3]);
        assert_eq!(topics(&["the price of tea is 4", "Price of cups: 7", "host a.example"]), "price, host, cups, example");
        assert_eq!(more("fact", "facts", &["the price of tea", "price of cups"]).unwrap(), "… 2 more facts in the mission's file: price, cups. MemorySearch(query=\"a word of it\") shows them");
        assert_eq!(more("fact", "facts", &[]), None);
    }

    #[test]
    fn facts_out_of_view_come_back_when_a_call_turns_to_them() {
        let mut facts: Vec<Belief> = (0..60).map(|i| fact(i, &format!("Month {i}: the till is off, invoice R-{} at the shop", 4000 + i * 13))).collect();
        facts[59].derived_from = vec!["F3".into(), "F59".into()];
        let aside = facts_aside(&facts, "check invoice R-4065", 1_500);
        assert!(aside.contains("F3") && !aside.contains("F5") && !aside.contains("F59") && aside.len() > 30, "{aside:?}");
        assert!(facts_aside(&facts, "", 100_000).is_empty());
        let session = "in-view-test";
        assert_eq!(aside_for(session, "g"), None);
        set_aside(session, "g", &facts, aside.clone(), Some(vec!["N4 the ladder is behind the oak door".into()]));
        assert_eq!((aside_for(session, "g").map(|a| a.ids), aside_for(session, "another")), (Some(aside), None));
        let line = touched(session, "grep 'invoice R-4039' books/*.csv").unwrap();
        assert!(line.contains("F3 [inferred] Month 3:") && line.lines().count() == 2, "{line}");
        assert_eq!(touched(session, "grep 'invoice R-4039' books/*.csv"), None, "once");
        assert_eq!(touched(session, "ls invoice shop till"), None, "nothing that tells one from another");
        // Another goal has other facts; the notes stay.
        set_aside(session, "another", &[], HashSet::new(), None);
        assert!(touched(session, "open the oak door").unwrap().contains("N4 the ladder"));
        assert_eq!(aside_for(session, "g"), None);
        assert_eq!(touched("somebody else", "invoice R-4039"), None);
    }

    #[test]
    fn looking_for_what_a_call_touches_costs_no_time() {
        let facts: Vec<Belief> = (0..3_000).map(|i| fact(i, &format!("Month {i}: the till of shop{} is off, invoice R-{}", i % 40, 4000 + i * 13))).collect();
        let all = facts.iter().map(|f| f.id.clone()).collect();
        set_aside("in-view-speed", "g", &facts, all, None);
        let mut took: Vec<std::time::Duration> = (0..40).map(|i| {
            let started = std::time::Instant::now();
            assert!(touched("in-view-speed", &format!("grep 'invoice R-{}' {}", 4000 + i * 13, "a long command with many words ".repeat(100))).is_some());
            started.elapsed()
        }).collect();
        took.sort();
        eprintln!("[delay] facts a call touches, 3,000 aside: typical {:?}, worst {:?}", took[20], took[39]);
        assert!(took[20].as_millis() < 100, "{took:?}");
    }

    #[test]
    fn what_is_kept_is_read_back_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Kept::load(dir.path()), Kept::default());
        let kept = Kept { notes: vec![(3, "a".into())], failed: vec![(1, "`x` failed".into())], files: vec!["a.txt".into()], loose: vec!["it rains".into()] };
        kept.save(dir.path());
        assert_eq!(Kept::load(dir.path()), kept);
        let mut page = fact(9, "The kiln cools for two days");
        page.source = "https://kiln.example/a".into();
        let docs = documents(&[page], &kept);
        assert_eq!(docs.iter().map(|d| (d.id.as_str(), d.kind)).collect::<Vec<_>>(), [("F9", "fact"), ("N3", "note_to_self"), ("W1", "did_not_work")]);
        assert_eq!(docs[0].flags, "[inferred] from https://kiln.example/a");
    }
}
