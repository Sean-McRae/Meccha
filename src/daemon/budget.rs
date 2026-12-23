//! Budgets per agent (per day), per mission (over its span) and per day
//! (all missions), in wall-clock working time, tokens, and dollars when the
//! provider has pricing. Shown to the agent as pace in its turn context.
//! Over a daily budget the agent parks until the day resets; over the
//! mission budget it parks until the human raises it. Both escalate; nothing
//! is ever killed.

use chrono::{DateTime, Local, TimeZone};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Limit {
    pub tokens: Option<u64>,
    /// Working (generating and running tools) time, not sleeping time.
    pub hours: Option<f64>,
    pub usd: Option<f64>,
}

impl Limit {
    fn merged(mut self, over: Option<&Limit>) -> Limit {
        if let Some(o) = over {
            if o.tokens.is_some() {
                self.tokens = o.tokens;
            }
            if o.hours.is_some() {
                self.hours = o.hours;
            }
            if o.usd.is_some() {
                self.usd = o.usd;
            }
        }
        self
    }

    pub fn is_set(&self) -> bool {
        self.tokens.is_some() || self.hours.is_some() || self.usd.is_some()
    }
}

/// `daemon.budget` in config.json.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BudgetSettings {
    pub agent: Option<Limit>,
    pub mission: Option<Limit>,
    pub day: Option<Limit>,
    /// The span a mission's budget is paced over ("day 2 of 7").
    pub mission_days: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Budgets {
    /// One mission's root agent, per day.
    pub agent: Limit,
    /// One mission, over its whole span.
    pub mission: Limit,
    /// Every mission together, per day.
    pub day: Limit,
    pub mission_days: u32,
}

impl Budgets {
    /// Local servers: tokens cost nothing but time, so budgets are in hours
    /// (one or two agents share the server). Hosted with pricing: dollars.
    /// Hosted without pricing: tokens.
    pub fn defaults(local: bool, priced: bool, settings: Option<&BudgetSettings>) -> Self {
        let (agent, mission, day) = if local {
            (
                Limit { hours: Some(20.0), ..Default::default() },
                Limit { hours: Some(100.0), ..Default::default() },
                Limit { hours: Some(40.0), ..Default::default() },
            )
        } else if priced {
            (
                Limit { usd: Some(10.0), ..Default::default() },
                Limit { usd: Some(50.0), hours: Some(200.0), ..Default::default() },
                Limit { usd: Some(25.0), ..Default::default() },
            )
        } else {
            (
                Limit { tokens: Some(20_000_000), ..Default::default() },
                Limit { tokens: Some(100_000_000), hours: Some(200.0), ..Default::default() },
                Limit { tokens: Some(50_000_000), ..Default::default() },
            )
        };
        Budgets {
            agent: agent.merged(settings.and_then(|s| s.agent.as_ref())),
            mission: mission.merged(settings.and_then(|s| s.mission.as_ref())),
            day: day.merged(settings.and_then(|s| s.day.as_ref())),
            mission_days: settings.and_then(|s| s.mission_days).unwrap_or(7).max(1),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Spend {
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub wall_ms: u64,
    #[serde(default)]
    pub usd: f64,
}

impl Spend {
    pub fn add(&mut self, other: &Spend) {
        self.tokens += other.tokens;
        self.wall_ms += other.wall_ms;
        self.usd += other.usd;
    }

    pub fn hours(&self) -> f64 {
        self.wall_ms as f64 / 3_600_000.0
    }
}

/// The largest share of the limit used, over the dimensions it sets.
pub fn fraction(limit: &Limit, spend: &Spend) -> Option<f64> {
    let parts = [
        limit.tokens.map(|t| spend.tokens as f64 / t.max(1) as f64),
        limit.hours.map(|h| spend.hours() / h.max(1e-9)),
        limit.usd.map(|u| spend.usd / u.max(1e-9)),
    ];
    parts.into_iter().flatten().fold(None, |acc: Option<f64>, f| Some(acc.map_or(f, |a| a.max(f))))
}

/// Which dimension is over, in words.
pub fn over(limit: &Limit, spend: &Spend) -> Option<String> {
    if let Some(t) = limit.tokens.filter(|t| spend.tokens >= *t) {
        return Some(format!("{} of {} tokens", crate::tools::thousands(spend.tokens as usize), crate::tools::thousands(t as usize)));
    }
    if let Some(h) = limit.hours.filter(|h| spend.hours() >= *h) {
        return Some(format!("{:.1}h of {h:.0}h working time", spend.hours()));
    }
    if let Some(u) = limit.usd.filter(|u| spend.usd >= *u) {
        return Some(format!("${:.2} of ${u:.2}", spend.usd));
    }
    None
}

/// Today's spend, across missions. Rolls over at local midnight.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DayLedger {
    pub date: String,
    #[serde(default)]
    pub total: Spend,
    #[serde(default)]
    pub per_mission: BTreeMap<String, Spend>,
}

pub fn today(now: DateTime<Local>) -> String {
    now.format("%Y-%m-%d").to_string()
}

pub fn next_midnight(now: DateTime<Local>) -> DateTime<Local> {
    let date = now.date_naive() + chrono::Duration::days(1);
    Local
        .from_local_datetime(&date.and_hms_opt(0, 0, 0).expect("midnight"))
        .earliest()
        .unwrap_or(now + chrono::Duration::hours(24))
}

impl DayLedger {
    pub fn load(state_dir: &Path, now: DateTime<Local>) -> Self {
        let mut ledger: DayLedger = super::read_durable(&state_dir.join("day.json")).unwrap_or_default();
        ledger.roll(now);
        ledger
    }

    /// A new day starts empty.
    pub fn roll(&mut self, now: DateTime<Local>) -> bool {
        let day = today(now);
        if self.date != day {
            *self = DayLedger { date: day, ..Default::default() };
            return true;
        }
        false
    }

    pub fn add(&mut self, mission: &str, spend: &Spend) {
        self.total.add(spend);
        self.per_mission.entry(mission.to_string()).or_default().add(spend);
    }

    pub fn mission(&self, mission: &str) -> Spend {
        self.per_mission.get(mission).cloned().unwrap_or_default()
    }

    pub fn save(&self, state_dir: &Path) {
        if let Ok(bytes) = serde_json::to_vec_pretty(self) {
            let _ = super::write_durable(&state_dir.join("day.json"), &bytes);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Within,
    /// A daily budget is used up: sleep until it resets, and tell the human.
    ParkUntil { at: DateTime<Local>, scope: &'static str, detail: String },
    /// The mission's own budget is used up: sleep until the human raises it.
    Exhausted { detail: String },
}

pub fn verdict(budgets: &Budgets, mission: &Spend, agent_today: &Spend, day: &DayLedger, now: DateTime<Local>) -> Verdict {
    if let Some(detail) = over(&budgets.mission, mission) {
        return Verdict::Exhausted { detail };
    }
    if let Some(detail) = over(&budgets.day, &day.total) {
        return Verdict::ParkUntil { at: next_midnight(now), scope: "daily", detail };
    }
    if let Some(detail) = over(&budgets.agent, agent_today) {
        return Verdict::ParkUntil { at: next_midnight(now), scope: "agent's daily", detail };
    }
    Verdict::Within
}

/// The pace line for the agent's turn context, e.g.
/// `Budget: 38% of this mission's budget used, day 2 of 7 · 12% of today's`.
pub fn pace_text(budgets: &Budgets, mission: &Spend, created: DateTime<Local>, agent_today: &Spend, day: &DayLedger, now: DateTime<Local>) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(f) = fraction(&budgets.mission, mission) {
        let day_n = ((now - created).num_hours() / 24 + 1).max(1);
        parts.push(format!(
            "{:.0}% of this mission's budget used, day {day_n} of {}",
            (f * 100.0).min(999.0),
            budgets.mission_days
        ));
    }
    let today_f = [fraction(&budgets.agent, agent_today), fraction(&budgets.day, &day.total)]
        .into_iter()
        .flatten()
        .fold(None, |acc: Option<f64>, f| Some(acc.map_or(f, |a| a.max(f))));
    if let Some(f) = today_f {
        parts.push(format!("{:.0}% of today's", (f * 100.0).min(999.0)));
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!("Budget: {} (working time and tokens are measured by the harness; nothing stops when it runs out, the mission sleeps until the budget resets)", parts.join(" · ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(y: i32, m: u32, d: u32, h: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
    }

    #[test]
    fn defaults_follow_the_provider_and_settings_override_per_field() {
        let local_b = Budgets::defaults(true, false, None);
        assert!(local_b.mission.hours.is_some() && local_b.mission.usd.is_none());
        let hosted = Budgets::defaults(false, true, None);
        assert!(hosted.day.usd.is_some());
        let unpriced = Budgets::defaults(false, false, None);
        assert!(unpriced.day.tokens.is_some() && unpriced.day.usd.is_none());
        let custom = BudgetSettings {
            mission: Some(Limit { hours: Some(5.0), ..Default::default() }),
            mission_days: Some(2),
            ..Default::default()
        };
        let b = Budgets::defaults(true, false, Some(&custom));
        assert_eq!(b.mission.hours, Some(5.0));
        assert_eq!(b.mission_days, 2);
        assert_eq!(b.day, local_b.day);
    }

    #[test]
    fn pace_reads_as_share_used_and_day_of_span() {
        let b = Budgets {
            agent: Limit::default(),
            mission: Limit { hours: Some(10.0), ..Default::default() },
            day: Limit { hours: Some(4.0), ..Default::default() },
            mission_days: 7,
        };
        let mission = Spend { wall_ms: 13_680_000, ..Default::default() };
        let mut day = DayLedger { date: "2026-12-24".into(), ..Default::default() };
        day.add("m", &Spend { wall_ms: 1_700_000, ..Default::default() });
        let text = pace_text(&b, &mission, local(2026, 12, 23, 9), &Spend::default(), &day, local(2026, 12, 24, 10)).unwrap();
        assert!(text.contains("38% of this mission's budget used, day 2 of 7"), "{text}");
        assert!(text.contains("12% of today's"), "{text}");
    }

    #[test]
    fn over_a_daily_budget_parks_until_midnight_over_the_mission_budget_waits_for_the_human() {
        let b = Budgets {
            agent: Limit { tokens: Some(100), ..Default::default() },
            mission: Limit { tokens: Some(1000), ..Default::default() },
            day: Limit::default(),
            mission_days: 7,
        };
        let now = local(2026, 12, 23, 22);
        let day = DayLedger { date: today(now), ..Default::default() };
        let small = Spend { tokens: 10, ..Default::default() };
        assert_eq!(verdict(&b, &small, &small, &day, now), Verdict::Within);
        let agent_heavy = Spend { tokens: 150, ..Default::default() };
        match verdict(&b, &agent_heavy, &agent_heavy, &day, now) {
            Verdict::ParkUntil { at, .. } => assert_eq!(at, local(2026, 12, 24, 0)),
            other => panic!("{other:?}"),
        }
        let spent = Spend { tokens: 1000, ..Default::default() };
        assert!(matches!(verdict(&b, &spent, &small, &day, now), Verdict::Exhausted { .. }));
    }

    #[test]
    fn the_day_ledger_rolls_over_at_midnight() {
        let mut day = DayLedger::default();
        assert!(day.roll(local(2026, 12, 23, 23)));
        day.add("m", &Spend { tokens: 5, ..Default::default() });
        assert!(!day.roll(local(2026, 12, 23, 23)));
        assert_eq!(day.mission("m").tokens, 5);
        assert!(day.roll(local(2026, 12, 24, 0)));
        assert_eq!(day.total.tokens, 0);
    }
}
