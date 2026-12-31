//! Asking several search backends at once: which to start, when to stop.
//!
//! Two backends start together and their answers are fused. A backend that
//! fails, returns nothing usable or answers off topic is replaced by the
//! next in the chain at once; a silent one is hedged. Once one good answer
//! is in, the others get a short grace period, so the slowest never sets
//! the pace. The network is passed in, so this is tested without one.

use super::backends::{short_duration, BackendKind, Health, Outcome};
use super::rank::{self, SearchHit};
use super::SearchQuery;
use futures_util::stream::{FuturesUnordered, StreamExt};
use std::collections::VecDeque;
use std::future::Future;
use std::time::{Duration, SystemTime};
use tokio::time::Instant;

#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// Good answers to collect.
    pub want: usize,
    /// How long the rest may still take once one good answer is in.
    pub grace: Duration,
    /// Silence after which one more backend is started.
    pub hedge: Duration,
    pub deadline: Duration,
    /// Keep off-topic lists beside good ones: the caller judges each result.
    pub keep_all: bool,
}

impl Default for Pace {
    fn default() -> Self {
        Pace { want: 2, grace: Duration::from_millis(900), hedge: Duration::from_millis(1500), deadline: Duration::from_secs(12), keep_all: false }
    }
}

impl Pace {
    /// For the places asked when no engine answers: nothing else is left, so
    /// a slow line is waited for; with a good answer in, the rest get a
    /// moment only.
    pub fn last_resort(places: usize) -> Self {
        Pace { want: places.max(1), grace: Duration::from_secs(4), hedge: Duration::from_secs(1), deadline: Duration::from_secs(32), keep_all: true }
    }
}

/// Off-topic answers after which asking further engines is pointless: the
/// query itself is likely the problem.
const MAX_WEAK: usize = 3;

#[derive(Debug, Default, Clone)]
pub struct Report {
    /// Results per backend, in chain order.
    pub lists: Vec<Vec<SearchHit>>,
    pub used: Vec<String>,
    pub problems: Vec<String>,
    /// Engines that answered on topic.
    pub good: usize,
    /// Engines that answered at all, if only that they have nothing.
    pub answered: usize,
}

struct Run<'a> {
    search: &'a SearchQuery,
    terms: Vec<String>,
    lists: Vec<(usize, Vec<SearchHit>)>,
    report: Report,
    weak: usize,
}

impl Run<'_> {
    /// Keep an answer; true when it is a good one.
    fn take(&mut self, place: usize, kind: BackendKind, outcome: Outcome) -> bool {
        let name = kind.name();
        self.report.answered += matches!(outcome, Outcome::Results(_) | Outcome::Empty) as usize;
        let hits = match outcome {
            Outcome::Results(hits) => hits,
            Outcome::Blocked(reason) => return self.problem(format!("{name} blocked ({reason})")),
            Outcome::Empty => return self.problem(format!("{name} returned nothing")),
            Outcome::Failed(reason) => return self.problem(format!("{name} failed ({reason})")),
        };
        let hits: Vec<SearchHit> = hits.into_iter().filter(|h| self.search.admits(&h.url)).collect();
        if hits.is_empty() {
            return self.problem(format!("{name} found nothing on the asked sites"));
        }
        crate::live::web::found(name, &hits);
        let good = rank::on_topic(&hits, &self.terms);
        self.report.used.push(format!("{name} ({}{})", hits.len(), if good { "" } else { ", off topic" }));
        self.lists.push((place, hits));
        if kind == BackendKind::Arxiv {
            return false;
        }
        if good {
            self.report.good += 1;
        } else {
            self.weak += 1;
        }
        good
    }

    fn problem(&mut self, text: String) -> bool {
        self.report.problems.push(text);
        false
    }
}

/// Search with `kinds` in order of preference. `fetch` asks one backend and
/// records its health.
pub async fn run<F, Fut>(kinds: &[BackendKind], search: &SearchQuery, health: &Health, pace: Pace, fetch: F) -> Report
where
    F: Fn(BackendKind) -> Fut,
    Fut: Future<Output = Outcome>,
{
    let mut run = Run { search, terms: rank::content_terms(&search.text), lists: Vec::new(), report: Report::default(), weak: 0 };
    let mut queue: VecDeque<(usize, BackendKind)> = VecDeque::new();
    let mut extras: Vec<(usize, BackendKind)> = Vec::new();
    let mut resort: Vec<(usize, BackendKind)> = Vec::new();
    for (place, kind) in kinds.iter().copied().enumerate() {
        match health.available(kind, SystemTime::now()) {
            // arXiv holds papers of a few fields: beside the engines, never
            // instead of one.
            Ok(()) if kind == BackendKind::Arxiv => extras.push((place, kind)),
            Ok(()) => queue.push_back((place, kind)),
            // A dropped connection fails every engine at once: they go to the
            // end of the line, or searches would stay dead after it is back.
            Err(_) if kind != BackendKind::Arxiv && health.only_soft(kind) => resort.push((place, kind)),
            Err((left, reason)) => run.report.problems.push(format!("{} skipped ({reason}; retry in {})", kind.name(), short_duration(left))),
        }
    }
    queue.extend(resort);
    let mut asked: Vec<BackendKind> = Vec::new();
    let mut running = FuturesUnordered::new();
    let ask = |(place, kind): (usize, BackendKind)| {
        let answer = fetch(kind);
        async move { (place, kind, answer.await) }
    };
    for next in extras {
        asked.push(next.1);
        running.push(ask(next));
    }
    let started = Instant::now();
    let mut last_start = started;
    let mut first_good: Option<Instant> = None;
    let mut want = pace.want;
    let mut widened = false;
    let mut hedges = 0;
    loop {
        if run.report.good >= want && !widened && missing_distinctive(search, &run.lists) {
            // Enough answers, but none has a version, id, year or quoted
            // phrase the query names: one more index may.
            widened = true;
            want += 1;
        }
        let engines = asked.iter().filter(|k| **k != BackendKind::Arxiv).count();
        // With a good answer in hand, replacements only start early on.
        let may_start = run.weak < MAX_WEAK && (run.report.good == 0 || widened || started.elapsed() < pace.hedge);
        let short = if may_start { (want + hedges).saturating_sub(run.report.good + engines) } else { 0 };
        for next in queue.drain(..queue.len().min(short)) {
            asked.push(next.1);
            running.push(ask(next));
            last_start = Instant::now();
        }
        if asked.is_empty() || (run.report.good >= want && !asked.contains(&BackendKind::Arxiv)) {
            break;
        }
        let mut wake = started + pace.deadline;
        match first_good {
            Some(at) => wake = wake.min(at.max(last_start) + pace.grace),
            None if !queue.is_empty() => wake = wake.min(last_start + pace.hedge),
            None => {}
        }
        tokio::select! {
            Some((place, kind, outcome)) = running.next() => {
                asked.retain(|k| *k != kind);
                if run.take(place, kind, outcome) {
                    first_good.get_or_insert_with(Instant::now);
                }
            }
            _ = tokio::time::sleep_until(wake) => {
                if first_good.is_some() || started.elapsed() >= pace.deadline {
                    break;
                }
                hedges += 1;
            }
        }
    }
    drop(running);
    run.report.problems.extend(asked.iter().map(|k| format!("{} slow, not waited for", k.name())));
    // What an engine that missed the point returned only dilutes answers of
    // one that did not.
    if run.report.good > 0 && !pace.keep_all {
        run.lists.retain(|(_, hits)| rank::on_topic(hits, &run.terms));
    }
    run.lists.sort_by_key(|(place, _)| *place);
    run.report.lists = run.lists.into_iter().map(|(_, hits)| hits).collect();
    run.report
}

/// Whether some distinctive term of the query (see
/// [`super::distinctive_terms`]) appears in no top result.
fn missing_distinctive(search: &SearchQuery, lists: &[(usize, Vec<SearchHit>)]) -> bool {
    let texts: Vec<String> = lists.iter().flat_map(|(_, hits)| hits.iter().take(8)).map(SearchHit::text).collect();
    super::distinctive_terms(&search.text).iter().any(|term| !texts.iter().any(|t| t.contains(term.trim_matches('"'))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use crate::research::backends::BackendKind::*;

    fn hits(kind: BackendKind, title: &str, url: &str) -> Outcome {
        Outcome::Results(vec![SearchHit { title: title.into(), url: url.into(), snippet: String::new(), date: None, backend: kind.name().into(), position: 1 }])
    }

    const PACE: Pace = Pace { want: 2, grace: Duration::from_millis(60), hedge: Duration::from_millis(120), deadline: Duration::from_millis(600), keep_all: false };

    /// Run with scripted answers: (backend, delay in ms, outcome).
    async fn scripted(query: &str, script: Vec<(BackendKind, u64, Outcome)>) -> (Report, Vec<BackendKind>, u128) {
        scripted_with(Health::default(), query, script).await
    }

    async fn scripted_with(health: Health, query: &str, script: Vec<(BackendKind, u64, Outcome)>) -> (Report, Vec<BackendKind>, u128) {
        let kinds: Vec<BackendKind> = script.iter().map(|s| s.0).collect();
        let asked = Mutex::new(Vec::new());
        let search = SearchQuery::parse(query, &[], &[]);
        let started = Instant::now();
        let report = super::run(&kinds, &search, &health, PACE, |kind| {
            asked.lock().unwrap().push(kind);
            let (_, ms, outcome) = script.iter().find(|s| s.0 == kind).cloned().unwrap();
            async move {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                outcome
            }
        })
        .await;
        (report, asked.into_inner().unwrap(), started.elapsed().as_millis())
    }

    fn good(kind: BackendKind) -> Outcome {
        hits(kind, "Welding thin stainless sheet", "https://a.example/welding/stainless-sheet")
    }

    const Q: &str = "welding thin stainless sheet";

    #[tokio::test]
    async fn two_good_answers_are_enough() {
        let (report, asked, _) = scripted(Q, vec![(Exa, 20, good(Exa)), (Parallel, 5, good(Parallel)), (You, 1, good(You))]).await;
        assert_eq!(asked, vec![Exa, Parallel]);
        assert_eq!((report.good, report.lists.len()), (2, 2));
        assert_eq!(report.lists[0][0].backend, "exa", "chain order, not arrival order");
        assert_eq!(report.used, vec!["parallel (1)", "exa (1)"]);
    }

    #[tokio::test]
    async fn a_slow_engine_does_not_hold_up_a_fast_one() {
        let (report, asked, ms) = scripted(Q, vec![(Exa, 5, good(Exa)), (Parallel, 5_000, good(Parallel)), (You, 1, good(You))]).await;
        assert_eq!(asked, vec![Exa, Parallel]);
        assert!(ms < 400, "{ms}");
        assert_eq!(report.problems, vec!["parallel slow, not waited for"]);
    }

    #[tokio::test]
    async fn after_an_outage_engines_are_asked_again_but_blocked_ones_rest() {
        let mut health = Health::default();
        let now = SystemTime::now();
        for kind in [Exa, Parallel] {
            health.record(kind, &Outcome::Failed("timed out".into()), None, now, 0.5);
        }
        health.record(You, &Outcome::Blocked("rate limited (HTTP 429)".into()), None, now, 0.5);
        let script = vec![(Exa, 1, good(Exa)), (Parallel, 1, good(Parallel)), (You, 1, good(You)), (Firecrawl, 5, good(Firecrawl))];
        let (report, asked, _) = scripted_with(health, Q, script).await;
        assert_eq!(asked, vec![Firecrawl, Exa], "healthy first, then the soft failures");
        assert_eq!(report.good, 2);
        assert!(report.problems[0].starts_with("you skipped (rate limited (HTTP 429); retry in"), "{:?}", report.problems);
    }

    #[tokio::test]
    async fn blocked_and_off_topic_answers_are_replaced() {
        let home = hits(Exa, "Welding World - home", "https://welding.example/");
        let (report, asked, _) = scripted(Q, vec![(Exa, 1, home), (Parallel, 1, Outcome::Blocked("rate limited (HTTP 429)".into())), (You, 1, good(You)), (Firecrawl, 1, good(Firecrawl)), (Mwmbl, 1, good(Mwmbl))]).await;
        assert_eq!(asked.len(), 4);
        assert_eq!(report.good, 2);
        assert!(report.used.contains(&"exa (1, off topic)".to_string()), "{:?}", report.used);
        assert_eq!(report.lists.len(), 2, "off-topic results are left out when there are good ones");
        assert_eq!(report.problems, vec!["parallel blocked (rate limited (HTTP 429))"]);
    }

    #[tokio::test]
    async fn silence_is_hedged_and_ends_at_the_deadline() {
        let (report, asked, ms) = scripted(Q, vec![(Exa, 5_000, good(Exa)), (Parallel, 5_000, good(Parallel)), (You, 1, good(You))]).await;
        assert_eq!(asked, vec![Exa, Parallel, You]);
        assert_eq!(report.good, 1);
        assert!(ms < 500, "{ms}");
        let (report, _, ms) = scripted(Q, vec![(Exa, 5_000, good(Exa))]).await;
        assert!(report.lists.is_empty() && (500..2_000).contains(&ms), "{ms}");
    }

    #[tokio::test]
    async fn a_query_nothing_matches_stops_after_three_engines() {
        let other = |k| hits(k, "Something else", "https://b.example/else/where");
        let (report, asked, _) = scripted(Q, vec![(Exa, 1, other(Exa)), (Parallel, 1, other(Parallel)), (You, 1, other(You)), (Firecrawl, 1, other(Firecrawl)), (Mwmbl, 1, other(Mwmbl)), (Marginalia, 1, other(Marginalia))]).await;
        assert!((3..=4).contains(&asked.len()), "{asked:?}");
        assert_eq!(report.good, 0);
        assert!(report.lists.len() >= 3, "shown when there is nothing better");
    }

    #[tokio::test]
    async fn a_missing_version_or_phrase_asks_one_more_engine() {
        let script = vec![(Exa, 1, good(Exa)), (Parallel, 1, good(Parallel)), (You, 1, good(You)), (Firecrawl, 1, good(Firecrawl))];
        let (report, asked, _) = scripted("welding thin stainless sheet 316L", script).await;
        assert_eq!(asked, vec![Exa, Parallel, You], "once, not until found");
        assert_eq!(report.good, 3);
    }

    #[tokio::test]
    async fn arxiv_comes_beside_the_engines_not_instead_of_one() {
        let (report, asked, _) = scripted(Q, vec![(Exa, 1, good(Exa)), (Arxiv, 10, good(Arxiv)), (Parallel, 1, good(Parallel))]).await;
        assert_eq!(asked.len(), 3);
        assert_eq!((report.good, report.lists.len()), (2, 3));
        let (_, _, ms) = scripted(Q, vec![(Exa, 1, good(Exa)), (Arxiv, 5_000, good(Arxiv)), (Parallel, 1, good(Parallel))]).await;
        assert!(ms < 400, "{ms}");
    }

    /// On a busy machine or a slow line every place takes ten seconds or
    /// more; giving up then left the model with nothing.
    #[tokio::test]
    async fn the_last_resort_waits_for_a_slow_line_but_not_beyond_a_good_answer() {
        let search = SearchQuery::parse("walk cycle", &[], &[]);
        // A hundred times faster than real.
        let real = Pace::last_resort(2);
        let pace = Pace { grace: real.grace / 100, hedge: real.hedge / 100, deadline: real.deadline / 100, ..real };
        let ask = |slow: u64| {
            let search = &search;
            async move {
                let began = Instant::now();
                let hit = SearchHit { title: "walk cycle".into(), url: "https://a.example/walk".into(), snippet: "a walk cycle".into(), date: None, backend: "x".into(), position: 1 };
                let report = super::run(&[Github, HackerNews], search, &Health::default(), pace, |kind| {
                    let hit = hit.clone();
                    async move {
                        tokio::time::sleep(Duration::from_millis(10 * if kind == Github { slow } else { 90 })).await;
                        Outcome::Results(vec![hit])
                    }
                })
                .await;
                (report.good, began.elapsed())
            }
        };
        assert_eq!(ask(18).await.0, 1, "eighteen seconds are waited for");
        let (good, took) = ask(1).await;
        assert!(good == 1 && took < pace.deadline, "{took:?}");
        assert_eq!(ask(80).await.0, 0);
    }
}
