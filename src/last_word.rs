//! What the person gets when an answer was held against something.
//!
//! An answer is there, then Meccha sends word back: what it saw happen, a
//! helper's report, a judge, a hook. The model's next reply may be the answer
//! put right, or it may only speak to whoever checked ("OK on the numbers,
//! the rest is unchanged"). The person knows nothing of the check, so they
//! must never get the second kind instead of the answer. Asking for "only
//! OK" is not enough: models say more than they are asked to. So the reply
//! is held beside the answer it follows, and takes its place only if it can.
//!
//! News from outside is another matter: a watched program is ready, a command
//! ended, a helper reports, somebody writes. Then what was said before was
//! often only that something is awaited, and what comes after is the answer.

use crate::provider::{Block, ChatRequest, Message};
use std::collections::BTreeSet;
use std::time::Duration;

const TIME: Duration = Duration::from_secs(60);

/// What goes to the person.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Goes {
    /// The answer that was there; the reply only spoke of it.
    Before,
    /// The reply, which is a whole answer.
    After,
    /// The reply tells of a change the answer does not know of, and leaves
    /// out the rest: the maker is asked for one whole text. The answer, then
    /// the reply, when that does not come.
    Both,
}

impl Goes {
    pub fn text(self, before: &str, after: &str) -> String {
        match self {
            Goes::Before => before.to_string(),
            Goes::After => after.to_string(),
            Goes::Both => format!("{}\n\n{}", before.trim_end(), after.trim_start()),
        }
    }
}

/// What came between an answer and the reply after it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Since {
    /// Meccha sent word back about the answer.
    Check,
    /// Something happened outside: an event, a finished command, a message.
    Event,
    /// A helper reported, or something looked up arrived.
    Report,
}

fn words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// Where it is plain without asking anybody.
fn plain(before: &str, after: &str) -> Option<Goes> {
    if after.trim().is_empty() || crate::witness::stands(after) {
        return Some(Goes::Before);
    }
    if before.trim().is_empty() {
        return Some(Goes::After);
    }
    // An answer given again says most of what it said before.
    let (old, new) = (words(before), words(after));
    let kept = old.intersection(&new).count();
    (kept * 10 >= old.len() * 6 && after.chars().count() * 2 >= before.chars().count()).then_some(Goes::After)
}

/// Where nobody has to be asked. After an event the reply is the answer
/// unless it is so much shorter that a report may be lost with the old one;
/// after a helper's report a shorter one may only speak of the report.
fn at_once(before: &str, after: &str, since: Since) -> Option<Goes> {
    plain(before, after).or_else(|| {
        let (old, new) = (before.chars().count(), after.chars().count());
        let takes_over = match since {
            Since::Check => false,
            Since::Event => new * 2 >= old,
            Since::Report => new >= old,
        };
        takes_over.then_some(Goes::After)
    })
}

/// Asked for when a reply holds news and is no answer.
pub fn one_text() -> String {
    format!("{}\nWhat you just wrote speaks to somebody who checked. The person has seen none of that and gets one text from you. Write it now: the full answer as it stands after what you found, as if it were the first, with nothing about a check, a helper or an earlier version. No more work is needed for it.\n</report_after_answer>", crate::agent::REPORT_OPEN)
}

const CHECKED: &str = "Somebody asked for a piece of work and X was written to them as the answer. Then a colleague had it checked, and Y is what was said after the check. The person has not heard of any check. Decide what they are given.";
const NEWS: &str = "Somebody asked for a piece of work and X was said while something was still awaited. Then it came in (something happened, or a helper reported), and Y is what was said after it. Decide what the person is given. When X says little more than what is awaited or under way, it is \"Y\".";
const ASK: &str = "

\"Y\": it takes the place of X. On its own it gives them everything X gave them, put right where it had to be.
\"X\": Y adds nothing for them. It speaks of X, of the check, or to the colleague, or says that all is as it was.
\"B\": both, X first. Y tells of something that was changed since and X does not know of, and leaves out other things X has.

Answer with JSON only: {\"gets\": \"X\", \"Y\" or \"B\"}";

/// Start and end of a long text, with its length: whether something is whole
/// shows there.
fn view(text: &str) -> String {
    const PART: usize = 3_000;
    let all: Vec<char> = text.chars().collect();
    if all.len() <= PART * 2 {
        return text.to_string();
    }
    let part = |c: &[char]| c.iter().collect::<String>();
    format!("{}\n[… {} characters left out here …]\n{}", part(&all[..PART]), all.len() - PART * 2, part(&all[all.len() - PART..]))
}

/// Whether anything was done since the answer: calls after the last message
/// without any, the newest one (the reply itself) left out.
pub fn worked_since(messages: &[Message]) -> bool {
    let calls = |m: &Message| m.content.iter().any(|b| matches!(b, Block::ToolUse { .. }));
    let earlier = messages.iter().rposition(|m| m.role == "assistant").map_or(messages, |i| &messages[..i]);
    earlier.iter().rev().find(|m| m.role == "assistant").is_some_and(calls)
}

/// What the person gets of an answer and the reply that came after word was
/// sent back about it, or news came in. `worked`: something was done in
/// between. `whole`: whether the answer, and the reply, have the form that
/// was asked for (JSON of a schema); `None` when no form was asked for.
pub async fn which(provider: &crate::provider::ProviderClient, model: &str, before: &str, after: &str, since: Since, worked: bool, whole: Option<(bool, bool)>) -> Goes {
    if let Some((old, new)) = whole {
        return if new || (!old && since != Since::Check) { Goes::After } else { Goes::Before };
    }
    if let Some(goes) = at_once(before, after, since) {
        return goes;
    }
    let text = format!("<X>\n{}\n</X>\n\n<Y>\n{}\n</Y>\n\nY was written {}.", view(before), view(after), if worked { "after more work was done" } else { "without any more work being done" });
    let ask = format!("{}{ASK}", if since == Since::Check { CHECKED } else { NEWS });
    let request = ChatRequest::new(model, &ask, vec![Message::user_text(text)], Vec::new(), 4_000);
    let said = match tokio::time::timeout(TIME, provider.complete(&request)).await {
        Ok(Ok(reply)) => crate::judge::choice_of(&reply.text(), "gets", &['X', 'Y', 'B']),
        _ => None,
    };
    match said {
        Some('Y') => Goes::After,
        Some('B') => Goes::Both,
        Some(_) => Goes::Before,
        // Nobody could say: nothing is lost, and talk about a check that
        // changed nothing stays out.
        None if since != Since::Check && after.chars().count() * 2 >= before.chars().count() => Goes::After,
        None if worked || since != Since::Check => Goes::Both,
        None => Goes::Before,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_reply_that_is_plainly_an_answer_or_plainly_none() {
        let report = "Six findings.\n1. Any order can be read by its number.\n2. The template runs what is typed.";
        assert_eq!(plain(report, " **OK.** "), Some(Goes::Before));
        assert_eq!(plain(report, "\n"), Some(Goes::Before));
        assert_eq!(plain(report, "OK on the numbers. The full answer above is unchanged."), None);
        assert_eq!(plain(report, &report.replace("Six", "Five")), Some(Goes::After));
        assert_eq!(plain("The total is 123.", "The total is 456."), Some(Goes::After));
        assert_eq!(plain("The total is 123.", "Both agree, so it stays."), None);
        assert_eq!(plain("", "Done."), Some(Goes::After));
        assert_eq!(Goes::Both.text("A\n", "\nB"), "A\n\nB");
    }

    #[test]
    fn what_comes_after_news_is_the_answer_unless_much_would_be_lost() {
        let (waiting, up) = ("waiting for the server", "the server is ready");
        assert_eq!(at_once(waiting, up, Since::Event), Some(Goes::After));
        // About a check, or a helper's report, somebody is asked.
        assert_eq!((at_once(waiting, up, Since::Check), at_once(waiting, up, Since::Report)), (None, None));
        assert_eq!(at_once("Two.", "There are three of them.", Since::Report), Some(Goes::After));
        let report = "Six findings. Any order can be read by its number, and the template runs what is typed into it.";
        assert_eq!(at_once(report, "Build done, no change.", Since::Event), None);
        assert_eq!(at_once(report, "OK", Since::Event), Some(Goes::Before));
    }

    #[test]
    fn work_since_the_answer_is_told_from_work_before_it() {
        let call = Message::assistant_blocks(vec![Block::ToolUse { id: "1".into(), name: "Read".into(), input: json!({}) }]);
        let result = Message::user_blocks(vec![Block::ToolResult { tool_use_id: "1".into(), content: "x".into(), is_error: false }]);
        let (answer, check, reply) = (Message::assistant_text("A"), Message::user_text("check"), Message::assistant_text("R"));
        let mut talk = vec![Message::user_text("q"), call.clone(), result.clone(), answer, check];
        talk.push(reply.clone());
        assert!(!worked_since(&talk));
        talk.pop();
        talk.extend([call, result, reply]);
        assert!(worked_since(&talk));
    }
}
