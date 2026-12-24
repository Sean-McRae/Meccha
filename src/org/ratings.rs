//! Persistent idea ratings: a Bradley–Terry fit over every comparison an
//! idea has been in, judged or measured.
//!
//! A brainstorm's tournament used to rank its own pool once and forget it.
//! Now every idea and every comparison is kept in `ratings.jsonl` in the
//! organization's directory, across brainstorms and cycles:
//!
//! - **Judged games.** Each pair is judged in both presentation orders by
//!   a judge whose model is not the generator's (when more than one model
//!   is configured); two orders that disagree count as a draw, so position
//!   bias cancels instead of deciding.
//! - **Measured games.** When two lines that test rated ideas both have a
//!   score Meccha measured on the charter's metric, that comparison is a
//!   game too, worth `org.experimentWeight` judged games (default 5), and
//!   judged games on that same pair stop counting: an experiment overrides
//!   the judges. Judges and generators earn track records from it.
//! - **Pairing.** Swiss-style: ideas with close ratings that have not met
//!   yet, under-played ideas first, so few judgements go far.
//! - **Fit.** Weighted Bradley–Terry by minorization–maximization with one
//!   virtual draw per idea against a reference (so a single win does not
//!   send an idea to infinity); deterministic.

use super::discovery::{self, Idea};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const RATINGS: &str = "ratings.jsonl";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Record {
    Idea {
        key: String,
        text: String,
        #[serde(default)]
        test: String,
        /// The generator's model.
        #[serde(default)]
        by: String,
        #[serde(default)]
        cycle: u64,
    },
    Game {
        a: String,
        b: String,
        /// 1: a won, 0: b won, 0.5: a draw.
        score: f64,
        #[serde(default = "one")]
        weight: f64,
        /// judged or experiment.
        source: String,
        /// The judge's model (judged games).
        #[serde(default, skip_serializing_if = "String::is_empty")]
        judge: String,
        #[serde(default)]
        cycle: u64,
    },
}

fn one() -> f64 {
    1.0
}

/// A stable key for an idea's text.
pub fn key(text: &str) -> String {
    let sig = discovery::signature(text);
    format!("I{:012x}", sig.iter().take(2).fold(0u64, |acc, x| acc.rotate_left(17) ^ x) & 0xffff_ffff_ffff)
}

pub fn load(dir: &Path) -> Vec<Record> {
    crate::daemon::read_jsonl(&dir.join(RATINGS))
}

pub fn append(dir: &Path, records: &[Record]) {
    for r in records {
        let _ = crate::daemon::append_jsonl_synced(&dir.join(RATINGS), r);
    }
}

#[derive(Clone, Debug, Default)]
pub struct Book {
    pub ideas: Vec<(String, String, String, String)>,
    pub games: Vec<(String, String, f64, f64, String, String)>,
}

impl Book {
    pub fn from_records(records: &[Record]) -> Book {
        let mut b = Book::default();
        for r in records {
            match r {
                Record::Idea { key, text, test, by, .. } => {
                    if !b.ideas.iter().any(|(k, ..)| k == key) {
                        b.ideas.push((key.clone(), text.clone(), test.clone(), by.clone()));
                    }
                }
                Record::Game { a, b: bb, score, weight, source, judge, .. } => b.games.push((a.clone(), bb.clone(), *score, *weight, source.clone(), judge.clone())),
            }
        }
        b
    }
    pub fn index(&self, key: &str) -> Option<usize> {
        self.ideas.iter().position(|(k, ..)| k == key)
    }
    /// Games that count: judged games on a pair an experiment compared are
    /// dropped.
    pub fn counted(&self) -> Vec<(usize, usize, f64, f64)> {
        let measured: Vec<(String, String)> = self.games.iter().filter(|g| g.4 == "experiment").map(|g| (g.0.clone(), g.1.clone())).collect();
        let same = |a: &str, b: &str| measured.iter().any(|(x, y)| (x == a && y == b) || (x == b && y == a));
        self.games
            .iter()
            .filter(|g| g.4 == "experiment" || !same(&g.0, &g.1))
            .filter_map(|g| Some((self.index(&g.0)?, self.index(&g.1)?, g.2, g.3)))
            .collect()
    }
    /// Strengths (Bradley–Terry, mean 1), one per idea.
    pub fn strengths(&self) -> Vec<f64> {
        bt_fit(self.ideas.len(), &self.counted())
    }
    /// Games each idea has been in (counted ones).
    pub fn played(&self) -> Vec<f64> {
        let mut n = vec![0.0; self.ideas.len()];
        for (i, j, _, w) in self.counted() {
            n[i] += w;
            n[j] += w;
        }
        n
    }
}

/// Weighted Bradley–Terry by minorization–maximization. `games` are
/// `(i, j, score of i, weight)`; each item also draws once against a fixed
/// reference of strength 1. Returns strengths normalized to mean 1.
pub fn bt_fit(n: usize, games: &[(usize, usize, f64, f64)]) -> Vec<f64> {
    let mut p = vec![1.0f64; n];
    if n == 0 {
        return p;
    }
    for _ in 0..200 {
        let mut next = vec![0.0; n];
        let mut change = 0.0f64;
        for i in 0..n {
            // Wins: the virtual half-win against the reference, plus games.
            let mut wins = 0.5;
            let mut denom = 1.0 / (p[i] + 1.0);
            for &(a, b, s, w) in games {
                if a == i {
                    wins += w * s;
                    denom += w / (p[a] + p[b]);
                } else if b == i {
                    wins += w * (1.0 - s);
                    denom += w / (p[a] + p[b]);
                }
            }
            next[i] = (wins / denom).max(1e-6);
        }
        let mean = next.iter().sum::<f64>() / n as f64;
        for i in 0..n {
            let v = next[i] / mean;
            change = change.max((v - p[i]).abs());
            p[i] = v;
        }
        if change < 1e-9 {
            break;
        }
    }
    p
}

/// Up to `k` pairs to judge next: ideas sorted by rating, each paired with
/// the closest-rated one it has not met, under-played ideas first.
pub fn next_pairs(book: &Book, among: &[usize], k: usize) -> Vec<(usize, usize)> {
    let s = book.strengths();
    let played = book.played();
    let met = |a: usize, b: usize| book.counted().iter().any(|&(x, y, _, _)| (x == a && y == b) || (x == b && y == a));
    let mut order: Vec<usize> = among.to_vec();
    order.sort_by(|&a, &b| played[a].partial_cmp(&played[b]).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(&b)));
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut used = vec![0usize; book.ideas.len()];
    for &a in &order {
        if out.len() >= k {
            break;
        }
        if used[a] >= 2 {
            continue;
        }
        let partner = among
            .iter()
            .copied()
            .filter(|&b| b != a && used[b] < 2 && !met(a, b) && !out.iter().any(|&(x, y)| (x == a && y == b) || (x == b && y == a)))
            .min_by(|&x, &y| (s[x] - s[a]).abs().partial_cmp(&(s[y] - s[a]).abs()).unwrap_or(std::cmp::Ordering::Equal).then(x.cmp(&y)));
        if let Some(b) = partner {
            used[a] += 1;
            used[b] += 1;
            out.push((a.min(b), a.max(b)));
        }
    }
    out
}

/// The game from two judgements of one pair, A first then B first
/// (`Some(true)`: the idea shown first won). Agreement is a win, a split a
/// draw; a missing verdict leaves the other one.
pub fn both_orders(ab: Option<bool>, ba: Option<bool>) -> Option<f64> {
    let a_from_ab = ab.map(|w| if w { 1.0 } else { 0.0 });
    let a_from_ba = ba.map(|w| if w { 0.0 } else { 1.0 });
    match (a_from_ab, a_from_ba) {
        (Some(x), Some(y)) => Some((x + y) / 2.0),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

/// Register ideas (once each by key) and return their keys.
pub fn add_ideas(dir: &Path, ideas: &[Idea], by: &[String], cycle: u64) -> Vec<String> {
    let book = Book::from_records(&load(dir));
    let mut new = Vec::new();
    let mut keys = Vec::new();
    for idea in ideas {
        let k = key(&format!("{} {}", idea.text, idea.test));
        if book.index(&k).is_none() && !new.iter().any(|r: &Record| matches!(r, Record::Idea { key, .. } if *key == k)) {
            new.push(Record::Idea { key: k.clone(), text: idea.text.clone(), test: idea.test.clone(), by: by.get(idea.from.wrapping_sub(1)).cloned().unwrap_or_default(), cycle });
        }
        keys.push(k);
    }
    append(dir, &new);
    keys
}

/// The rated idea closest to `text` at or above `threshold`.
pub fn match_idea(dir: &Path, text: &str, threshold: f64) -> Option<String> {
    let book = Book::from_records(&load(dir));
    let sig = discovery::signature(text);
    book.ideas
        .iter()
        .map(|(k, t, test, _)| (k, discovery::similarity(&sig, &discovery::signature(&format!("{t} {test}")))))
        .filter(|(_, s)| *s >= threshold)
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(k, _)| k.clone())
}

/// A measured comparison of two rated ideas (their lines' scores), and the
/// track-record outcomes it settles: the generators of both ideas, and the
/// judges who had judged that pair.
#[allow(clippy::too_many_arguments)]
pub fn record_experiment(dir: &Path, a: &str, b: &str, a_score: f64, b_score: f64, goal_max: bool, weight: f64, cycle: u64) -> Vec<super::track::Outcome> {
    use super::track::{role, Outcome, OutcomeKind};
    if a == b || (a_score - b_score).abs() < 1e-12 {
        return Vec::new();
    }
    let a_won = if goal_max { a_score > b_score } else { a_score < b_score };
    append(dir, &[Record::Game { a: a.into(), b: b.into(), score: if a_won { 1.0 } else { 0.0 }, weight, source: "experiment".into(), judge: String::new(), cycle }]);
    let book = Book::from_records(&load(dir));
    let mut out = Vec::new();
    for (k, won) in [(a, a_won), (b, !a_won)] {
        if let Some((_, _, _, by)) = book.ideas.iter().find(|i| i.0 == k) {
            if !by.is_empty() {
                out.push(Outcome::new(by, role::GENERATOR, if won { OutcomeKind::IdeaWonExperiment } else { OutcomeKind::IdeaLostExperiment }).evidence(vec![format!("{a} vs {b} measured {a_score} vs {b_score}")]));
            }
        }
    }
    for g in book.games.iter().filter(|g| g.4 == "judged" && !g.5.is_empty()) {
        let judged_a = if g.0 == a && g.1 == b { g.2 } else if g.0 == b && g.1 == a { 1.0 - g.2 } else { continue };
        if (judged_a - 0.5).abs() < 1e-9 {
            continue;
        }
        let matched = (judged_a > 0.5) == a_won;
        out.push(Outcome::new(&g.5, role::JUDGE, if matched { OutcomeKind::JudgeMatchedExperiment } else { OutcomeKind::JudgeContradictedExperiment }));
    }
    out
}

/// "1. idea · rating 1.42 · 3 games (1 measured)" rows, best first, for
/// the given keys.
pub fn ranked(dir: &Path, keys: &[String]) -> Vec<(String, String, f64, f64)> {
    let book = Book::from_records(&load(dir));
    let s = book.strengths();
    let played = book.played();
    let mut rows: Vec<(String, String, f64, f64)> = keys.iter().filter_map(|k| book.index(k)).map(|i| (book.ideas[i].0.clone(), book.ideas[i].1.clone(), s[i], played[i])).collect();
    rows.dedup_by(|a, b| a.0 == b.0);
    rows.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
    rows
}

/// The ideas' generators' models by key (judges avoid them).
pub fn generators(dir: &Path) -> BTreeMap<String, String> {
    Book::from_records(&load(dir)).ideas.into_iter().map(|(k, _, _, by)| (k, by)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bradley_terry_ranks_by_who_beat_whom_and_stays_finite() {
        // A beats B twice, B beats C twice, A beats C once.
        let s = bt_fit(3, &[(0, 1, 1.0, 1.0), (0, 1, 1.0, 1.0), (1, 2, 1.0, 1.0), (1, 2, 1.0, 1.0), (0, 2, 1.0, 1.0)]);
        assert!(s[0] > s[1] && s[1] > s[2], "{s:?}");
        assert!(s.iter().all(|x| x.is_finite() && *x > 0.0));
        // One win does not run away (the virtual draw).
        let s = bt_fit(2, &[(0, 1, 1.0, 1.0)]);
        assert!(s[0] > s[1] && s[0] / s[1] < 10.0, "{s:?}");
        // Draws and weights.
        let s = bt_fit(2, &[(0, 1, 0.5, 3.0)]);
        assert!((s[0] - s[1]).abs() < 1e-6);
        assert_eq!(bt_fit(3, &[]), vec![1.0, 1.0, 1.0]);
    }

    #[test]
    fn both_orders_cancel_position_bias() {
        assert_eq!(both_orders(Some(true), Some(false)), Some(1.0), "A won as first and as second");
        assert_eq!(both_orders(Some(true), Some(true)), Some(0.5), "the first shown won each time: a draw");
        assert_eq!(both_orders(None, Some(true)), Some(0.0));
        assert_eq!(both_orders(None, None), None);
    }

    #[test]
    fn an_experiment_overrides_the_judges_and_settles_their_track_record() {
        let dir = tempfile::tempdir().unwrap();
        let ideas = vec![Idea { text: "cache the parse tree".into(), test: "bench".into(), from: 1, ..Default::default() }, Idea { text: "vectorize the inner loop".into(), test: "bench".into(), from: 2, ..Default::default() }];
        let keys = add_ideas(dir.path(), &ideas, &["gen-a".into(), "gen-b".into()], 1);
        assert_eq!(keys.len(), 2);
        assert_eq!(add_ideas(dir.path(), &ideas, &[], 2), keys, "an idea is registered once");
        // Judges prefer the cache idea three times.
        for _ in 0..3 {
            append(dir.path(), &[Record::Game { a: keys[0].clone(), b: keys[1].clone(), score: 1.0, weight: 1.0, source: "judged".into(), judge: "judge-x".into(), cycle: 1 }]);
        }
        assert_eq!(ranked(dir.path(), &keys)[0].0, keys[0]);
        // The measurement says vectorizing is faster (lower is better).
        let outcomes = record_experiment(dir.path(), &keys[0], &keys[1], 9.0, 4.0, false, 5.0, 2);
        let rows = ranked(dir.path(), &keys);
        assert_eq!(rows[0].0, keys[1], "the experiment overrides the judges: {rows:?}");
        assert_eq!(rows[0].3, 5.0, "judged games on a measured pair stop counting");
        let kinds: Vec<_> = outcomes.iter().map(|o| (o.model.as_str(), o.kind)).collect();
        assert!(kinds.contains(&("gen-b", super::super::track::OutcomeKind::IdeaWonExperiment)));
        assert!(kinds.contains(&("gen-a", super::super::track::OutcomeKind::IdeaLostExperiment)));
        assert_eq!(kinds.iter().filter(|(m, k)| *m == "judge-x" && *k == super::super::track::OutcomeKind::JudgeContradictedExperiment).count(), 3);
        assert_eq!(match_idea(dir.path(), "vectorize the inner loop bench", 0.5), Some(keys[1].clone()));
    }

    #[test]
    fn swiss_pairing_meets_new_opponents_with_close_ratings() {
        let mut book = Book::default();
        for k in ["a", "b", "c", "d"] {
            book.ideas.push((k.into(), k.into(), String::new(), String::new()));
        }
        book.games.push(("a".into(), "b".into(), 1.0, 1.0, "judged".into(), String::new()));
        let pairs = next_pairs(&book, &[0, 1, 2, 3], 2);
        assert_eq!(pairs.len(), 2);
        assert!(!pairs.contains(&(0, 1)), "a and b already met: {pairs:?}");
        assert_eq!(pairs[0], (2, 3), "the unplayed ideas meet first");
    }
}
