//! The account of what was done while nobody was asked: what was sent,
//! bought, deleted or shared, what is left for the person, and the questions
//! the agent settled by itself. It goes with the turn's result, and each act
//! into the audit log.

use crate::permissions::acts::{self, ADMITS, DELETES, POSTS, SPENDS};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

/// Said with every question that is not put to the person.
pub const UNASKED: &str = "Nobody is asked now: the person chose that the work goes on to its end without them.";

/// What becomes of what only the person can give or do.
pub const LEFT: &str = "What only they can give or do (a password or a card you were not given, a robot check, a question of the system) you do not ask for and do not get round: leave that part, finish everything else, and say at the end what is left and where.";

/// One thing that was done outside, by its own word.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Did {
    /// "sent", "bought", "deleted" or "shared".
    pub kind: String,
    /// The text that went out, or the name of what was pressed.
    pub what: String,
    /// The program or the site.
    #[serde(rename = "where")]
    pub place: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub to: String,
}

/// Something that waits for the person.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Left {
    pub what: String,
    pub why: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decided {
    pub question: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub did: Vec<Did>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<Left>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub decided: Vec<Decided>,
}

/// Text on one line, and not a page of it.
fn line(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = words.chars().take(160).collect();
    let short = if short.len() < words.len() { format!("{}…", short.trim_end()) } else { short };
    crate::security::secrets::redact_known(&short).into_owned()
}

/// What a placed call does outside, as far as it was read before it is done.
pub fn acts_of(tool: &str, placed: &Value) -> Vec<Did> {
    let put = placed.get(if tool == "Browser" { "@page" } else { "@desk" });
    let names = put.and_then(|p| p.get("names")).and_then(Value::as_object);
    let pressed: Vec<&str> = names.into_iter().flatten().filter_map(|(_, n)| n.as_str()).collect();
    let pressed = if pressed.is_empty() { placed.get("target").and_then(Value::as_str).unwrap_or("").to_string() } else { pressed.join(", ") };
    let places = match tool {
        "Browser" => crate::tools::browser::sites(placed),
        _ => crate::tools::computer::programs(placed).into_iter().filter(|p| p != meccha_desk::hands::MOUSE).collect(),
    };
    let place = places.iter().map(|p| crate::tools::browser::site_name(p)).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ");
    let mut out = Vec::new();
    for effect in acts::of_call(tool, placed) {
        let kind = match effect.as_str() {
            POSTS => {
                out.extend(acts::sending::of_call(tool, placed).into_iter().map(|s| Did {
                    kind: "sent".into(),
                    what: line(if s.what.trim().is_empty() { &pressed } else { &s.what }),
                    place: line(crate::tools::browser::site_name(&s.place)),
                    to: Some(s.whom()).filter(|to| to != "?").map(|to| line(&to)).unwrap_or_default(),
                }));
                continue;
            }
            SPENDS => "bought",
            DELETES => "deleted",
            ADMITS => "shared",
            other => other,
        };
        // Each step of a list that does it, by its own control and row.
        let word = |of: &str, key: &str| put.and_then(|p| p.get(of)?.get(key)?.as_str()).unwrap_or("");
        let steps: Vec<String> = put
            .and_then(|p| p.get("steps")?.as_array())
            .into_iter()
            .flatten()
            .filter(|s| s["acts"].as_array().is_some_and(|all| all.iter().any(|a| a.as_str() == Some(effect.as_str()))))
            .filter_map(|s| s["key"].as_str())
            .map(|key| if word("of", key).is_empty() { word("names", key).to_string() } else { format!("{} ({})", word("names", key), word("of", key)) })
            .collect();
        for what in if steps.is_empty() { vec![pressed.clone()] } else { steps } {
            out.push(Did { kind: kind.into(), what: line(&what), place: line(&place), to: String::new() });
        }
    }
    out
}

impl Did {
    fn sentence(&self) -> String {
        let kind = self.kind.chars().next().map(|c| c.to_uppercase().collect::<String>() + &self.kind[c.len_utf8()..]).unwrap_or_default();
        let to = if self.to.is_empty() { String::new() } else { format!(" to {}", self.to) };
        let place = if self.place.is_empty() { String::new() } else { format!(" in {}", self.place) };
        let what = if self.what.is_empty() { String::new() } else { format!(": {}", self.what) };
        format!("{kind}{to}{place}{what}")
    }
}

impl Account {
    pub fn is_empty(&self) -> bool {
        self.did.is_empty() && self.left.is_empty() && self.decided.is_empty()
    }

    /// For the end of the answer; nothing where there is nothing to tell.
    pub fn told(&self) -> String {
        let part = |title: &str, rows: Vec<String>| if rows.is_empty() { None } else { Some(format!("{title}\n{}", rows.iter().map(|r| format!("- {r}")).collect::<Vec<_>>().join("\n"))) };
        [
            part("Done without asking you:", self.did.iter().map(Did::sentence).collect()),
            part("Left for you:", self.left.iter().map(|l| format!("{}: {}", l.what, l.why)).collect()),
            part("Decided without asking you:", self.decided.iter().map(|d| d.question.clone()).collect()),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n\n")
    }
}

/// The account of the turn that runs, of its helpers too.
#[derive(Default)]
pub struct Book {
    now: Mutex<Account>,
    /// What calls that run now are about to do, by their id.
    begun: Mutex<HashMap<String, Vec<Did>>>,
}

fn open<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|p| p.into_inner())
}

impl Book {
    /// A call that nobody was asked about begins.
    pub fn begins(&self, call: &str, tool: &str, placed: &Value) {
        let acts = acts_of(tool, placed);
        if !acts.is_empty() {
            open(&self.begun).insert(call.to_string(), acts);
        }
    }

    /// It is over; `failed` says how, when it went wrong.
    pub fn ends(&self, call: &str, failed: Option<&str>) {
        let Some(acts) = open(&self.begun).remove(call) else { return };
        for act in acts {
            match failed {
                None => self.did(act),
                Some(why) => {
                    // A list of steps may have come as far as this one.
                    let why = why.lines().next().unwrap_or("");
                    crate::security::audit::record("unasked-failed", &act.kind, &act.target(), &line(why));
                    self.left(&format!("Look whether this happened: {}", act.sentence()), &format!("the step did not end as it should ({})", line(why)));
                }
            }
        }
    }

    /// Something was done outside, and nobody was asked about it.
    pub fn did(&self, act: Did) {
        crate::security::audit::record("unasked", &act.kind, &act.target(), &act.what);
        let mut now = open(&self.now);
        // A doubt about the same act is settled by it.
        let doubt = format!("Look whether this happened: {}", act.sentence());
        now.left.retain(|l| l.what != doubt);
        now.did.push(act);
    }

    pub fn left(&self, what: &str, why: &str) {
        let one = Left { what: line(what), why: line(why) };
        let mut now = open(&self.now);
        if !now.left.contains(&one) {
            now.left.push(one);
        }
    }

    /// What would still be a question in full autonomy (an ask rule of the
    /// person's, a hook, a break-in) is left. What the agent hears.
    pub fn not_done(&self, tool: &str, what: &str, reason: &str) -> String {
        self.left(&format!("{tool}: {what}"), reason);
        crate::security::audit::record("unasked-refused", tool, what, reason);
        format!("Not done: {reason}. {UNASKED} So this one is not done either, and it is no question to wait for: do not try the same another way round. Reach the goal by a way that does not need it; where there is none, leave this part and say so at the end.")
    }

    pub fn decided(&self, question: &str) {
        let one = Decided { question: line(question) };
        let mut now = open(&self.now);
        if !now.decided.contains(&one) {
            now.decided.push(one);
        }
    }

    /// The turn was stopped in the middle of what it did: whether that still
    /// happened is for the person to see.
    pub fn broken_off(&self) {
        let calls: Vec<String> = open(&self.begun).keys().cloned().collect();
        for call in calls {
            self.ends(&call, Some("stopped in the middle"));
        }
    }

    /// All of it, for the result; the next turn begins with none.
    pub fn take(&self) -> Account {
        std::mem::take(&mut *open(&self.now))
    }
}

impl Did {
    fn target(&self) -> String {
        match (self.to.is_empty(), self.place.is_empty()) {
            (true, _) => self.place.clone(),
            (false, true) => self.to.clone(),
            _ => format!("{} in {}", self.to, self.place),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_act_is_named_with_where_and_to_whom() {
        let mail = json!({"action": "click", "target": "Send", "program": "Mail", "@desk": {"acts": [POSTS], "names": {"target": "Send"}, "sends": [{"place": "Mail", "to": "Anna", "what": "See you\nat eight"}]}});
        assert_eq!(acts_of("Computer", &mail), [Did { kind: "sent".into(), what: "See you at eight".into(), place: "Mail".into(), to: "Anna".into() }]);
        let shop = json!({"action": "click", "index": 3, "@page": {"sites": ["shop.example"], "acts": [SPENDS], "names": {"index": "Place order"}}});
        assert_eq!(acts_of("Browser", &shop), [Did { kind: "bought".into(), what: "Place order".into(), place: "shop.example".into(), to: String::new() }]);
        let list = json!({"action": "batch", "steps": ["click 12", "click 4"], "program": "Mail", "@desk": {"acts": [DELETES], "names": {"12": "Next", "4": "Delete"}, "of": {"4": "Request 39"}, "steps": [{"at": 2, "key": "4", "acts": [DELETES]}]}});
        assert_eq!(acts_of("Computer", &list), [Did { kind: "deleted".into(), what: "Delete (Request 39)".into(), place: "Mail".into(), to: String::new() }]);
        assert!(acts_of("Browser", &json!({"action": "click", "index": 3, "@page": {"sites": ["shop.example"]}})).is_empty());
        assert!(acts_of("Bash", &json!({"command": "git push"})).is_empty());
    }

    #[test]
    fn a_failed_act_is_named_as_a_doubt_until_it_is_done() {
        let book = Book::default();
        let shop = json!({"action": "click", "index": 3, "@page": {"sites": ["shop.example"], "acts": [SPENDS], "names": {"index": "Place order"}}});
        book.begins("1", "Browser", &shop);
        book.ends("1", Some("the page did not answer\nmore"));
        let doubt = book.take();
        assert!(doubt.did.is_empty() && doubt.left[0].what.contains("Place order") && doubt.left[0].why.contains("did not answer"), "{doubt:?}");
        book.begins("2", "Browser", &shop);
        book.ends("2", Some("the page did not answer"));
        book.begins("3", "Browser", &shop);
        book.ends("3", None);
        book.ends("3", None);
        let done = book.take();
        assert!(done.left.is_empty() && done.did.len() == 1, "{done:?}");
        assert_eq!(done.told(), "Done without asking you:\n- Bought in shop.example: Place order");
        assert!(book.take().is_empty());
        book.begins("4", "Browser", &shop);
        book.broken_off();
        assert!(book.take().left[0].why.contains("stopped in the middle"));
        assert_eq!(serde_json::to_value(&done).unwrap(), json!({"did": [{"kind": "bought", "what": "Place order", "where": "shop.example"}]}));
    }
}
