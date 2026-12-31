//! What a session asks, put to the program that leads it: permissions,
//! plans, questions, and the choices of commands. The words are those of the
//! terminal's dialogs, from the same code.

use super::asks::{Ask, End};
use super::{lock, page};
use crate::attention::PermissionWait;
use crate::interactive::{format_answers, PermissionWords, Question, DISMISSED};
use crate::select::{Choice, SelectOutcome, SelectSpec};
use crate::theme;
use crate::tools::ToolContext;
use crate::ui::{Asker, PermissionAsk, PermissionChoice, Prompter};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::sync::Mutex;

pub(crate) struct LivePrompter;

fn plain(text: &str) -> String {
    crate::input::strip_terminal_sequences(text).trim_end().to_string()
}

fn choice(line: &Value) -> &str {
    line["choice"].as_str().unwrap_or("")
}

// ── Permission and plan ─────────────────────────────────────────────────

/// What the Computer tool names beside the programs when it needs the mouse
/// and keyboard they share (`meccha_desk::hands::MOUSE`).
const MOUSE: &str = "your own mouse and keyboard";

/// Whether a call takes the person's own mouse, and the programs it is for.
pub(crate) fn takes_the_mouse(tool: &str, input: &Value) -> Option<String> {
    let programs: Vec<&str> = match &input["program"] {
        Value::String(one) => vec![one.as_str()],
        Value::Array(all) => all.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let shared = |step: &Value| step["by"].as_str().is_some_and(|by| by.trim().eq_ignore_ascii_case("shared"));
    let takes = programs.contains(&MOUSE) || shared(input) || input["steps"].as_array().is_some_and(|steps| steps.iter().any(shared));
    (tool == "Computer" && takes).then(|| programs.into_iter().filter(|program| *program != MOUSE).collect::<Vec<_>>().join(", "))
}

struct Permission {
    ask: Ask,
    rule: String,
    /// What the person was told last becomes of it in full autonomy.
    told: Mutex<&'static str>,
    /// While it is open it is something that needs the person.
    _waiting: PermissionWait,
}

/// What becomes of it when they switch it on now, for the app to say before.
fn in_full_autonomy(ask: &PermissionAsk) -> &'static str {
    match ask.judge {
        Some((engine, _)) if engine.holds_autonomy_back() => "waits",
        Some((_, true)) => "runs",
        Some((_, false)) => "left",
        None => "waits",
    }
}

impl Permission {
    fn open(ask: &PermissionAsk) -> Self {
        let (kind, id) = ask.asker.helper.unzip();
        let words = PermissionWords::new(kind, ask.tool, ask.input, ask.reason);
        let plan = words.tool == "ExitPlanMode";
        let label = |meant: PermissionChoice| words.approvals.iter().find(|(_, _, choice)| *choice == meant).map(|(_, label, _)| label.clone());
        let always = label(PermissionChoice::AllowAlways);
        let warned = words.warned(ask.reason);
        let told = in_full_autonomy(ask);
        let mut event = json!({
            "kind": if plan { "plan" } else { "permission" },
            "agent": kind,
            "agent_id": id,
            "tool": words.tool,
            "tool_use_id": (!ask.asker.call.is_empty()).then_some(ask.asker.call),
            // Nothing hidden: what would not be seen is written out.
            "input": theme::reveal_controls_in(&words.input),
            "title": words.title(),
            "warnings": warned.iter().map(|(text, _)| text).collect::<Vec<_>>(),
            "said": words.input["description"].as_str().filter(|_| words.tool == "Bash").map(theme::reveal_controls),
            "reason": ask.reason,
            "allow": label(PermissionChoice::Allow),
            "always": always,
            "deny": words.no_label(),
            "autonomy": told,
        });
        let parts: Vec<Value> = warned.iter().enumerate().flat_map(|(at, (_, parts))| parts.iter().map(move |text| json!({"warning": at, "text": text}))).collect();
        if !parts.is_empty() {
            event["parts"] = json!(parts);
        }
        if plan {
            event["text"] = json!(words.input["plan"].as_str().unwrap_or(""));
        }
        // A program may ask for the mouse in one line; what has a warning is
        // to be read whole.
        if let Some(app) = takes_the_mouse(&words.tool, &words.input).filter(|_| event["warnings"].as_array().is_some_and(Vec::is_empty)) {
            event["about"] = json!("mouse");
            event["app"] = json!(app);
            event["reason"] = json!(crate::tools::computer::why_the_mouse(&words.input).map(|why| theme::reveal_controls(&why)).unwrap_or_default());
            event["deny"] = json!("Not now");
        }
        let waiting = crate::attention::permission_waiting(&words.label, kind.unwrap_or(""));
        let may_always = always.is_some();
        let fits = move |line: &Value| matches!(choice(line), "allow" | "deny" | "stop") || (may_always && choice(line) == "always");
        Self { ask: Ask::open(event, ask.asker.helper.is_some(), fits), rule: words.grant.rule_text(), told: Mutex::new(told), _waiting: waiting }
    }

    /// How it ends without an answer: judged again when the person switched on
    /// full autonomy, else given up when they are not there. What they were
    /// told waits for them does wait, whatever they choose then; when a mode
    /// changes what becomes of it, they are told first.
    fn unanswered(&self, ask: &PermissionAsk) -> Option<End> {
        if let Some((engine, _)) = ask.judge {
            let mut told = lock(&self.told);
            let now = in_full_autonomy(ask);
            if engine.full_autonomy() {
                if *told != "waits" {
                    return Some(End::Freed);
                }
            } else if *told != now {
                *told = now;
                self.ask.say_again("autonomy", json!(now));
            }
        }
        (ask.while_there && !crate::presence::local().attended()).then_some(End::Away)
    }

    fn settle(&self, end: End) -> PermissionChoice {
        let line = match end {
            End::Away => return PermissionChoice::Away,
            End::Freed => return PermissionChoice::Freed,
            End::Stopped => return PermissionChoice::Interrupt,
            End::Answered(line) => line,
        };
        let note = line["note"].as_str().unwrap_or("").trim().to_string();
        let always = choice(&line) == "always";
        let choice = match choice(&line) {
            "allow" | "always" if !note.is_empty() => PermissionChoice::AllowWithNote { note, always },
            "always" => PermissionChoice::AllowAlways,
            "allow" => PermissionChoice::Allow,
            "deny" if !note.is_empty() => PermissionChoice::DenyWithFeedback(note),
            "deny" => PermissionChoice::Deny,
            _ => {
                super::interrupt();
                PermissionChoice::Interrupt
            }
        };
        let approved = matches!(choice, PermissionChoice::Allow | PermissionChoice::AllowAlways | PermissionChoice::AllowWithNote { .. });
        crate::approvals::record(&self.rule, approved);
        choice
    }
}

fn permission_now(ask: PermissionAsk) -> PermissionChoice {
    let open = Permission::open(&ask);
    open.settle(open.ask.wait(Some(&|| open.unanswered(&ask))))
}

// ── Questions ───────────────────────────────────────────────────────────

struct Questions {
    ask: Ask,
    all: Vec<Question>,
    /// Whether a plan holds full autonomy back, as they were told last. None:
    /// it waits for them in any mode.
    held: Option<Mutex<bool>>,
    _waiting: PermissionWait,
}

/// What becomes of a question of the agent's in full autonomy.
fn question_in_full_autonomy(held: bool) -> &'static str {
    if held { "waits" } else { "decided" }
}

fn labels(answer: &Value) -> Vec<&str> {
    answer["labels"].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

/// The question is closed without an answer, or everything stops.
fn turned_down(line: &Value) -> bool {
    matches!(choice(line), "deny" | "stop")
}

impl Questions {
    fn open(asker: Asker, questions: &Value) -> Result<Self, String> {
        let items = questions.as_array().ok_or("questions must be an array")?;
        let all: Vec<Question> = items.iter().map(Question::parse).collect();
        let first = all.first().ok_or("no questions given")?;
        let shown: Vec<Value> = all
            .iter()
            .map(|q| {
                let options: Vec<Value> = q
                    .options
                    .iter()
                    .map(|(label, about)| {
                        let mut option = json!({"label": label, "description": about});
                        if asker.call.is_empty() && q.closes.as_ref() == Some(label) {
                            option["closes"] = json!(true);
                        }
                        option
                    })
                    .collect();
                json!({"header": q.header, "question": q.question, "options": options, "multi": q.multi, "other": true, "secret": q.secret})
            })
            .collect();
        let (kind, id) = asker.helper.unzip();
        let theirs = asker.call.is_empty() || all.iter().any(|q| q.secret);
        let held = super::state::holds_autonomy_back();
        let event = json!({
            "kind": "question",
            "agent": kind,
            "agent_id": id,
            "tool_use_id": (!asker.call.is_empty()).then_some(asker.call),
            "questions": shown,
            "autonomy": question_in_full_autonomy(theirs || held),
        });
        let waiting = crate::attention::question_waiting(&first.question);
        let known: Vec<Vec<String>> = all.iter().map(|q| q.options.iter().map(|(label, _)| label.clone()).collect()).collect();
        let fits = move |line: &Value| {
            let given = line["answers"].as_array();
            turned_down(line) || given.is_some_and(|given| given.len() <= known.len() && given.iter().zip(&known).all(|(answer, known)| labels(answer).iter().all(|label| known.iter().any(|k| k == label))))
        };
        Ok(Self { ask: Ask::open(event, asker.helper.is_some(), fits), all, held: (!theirs).then(|| Mutex::new(held)), _waiting: waiting })
    }

    /// Tell them when another mode changes what would become of it.
    fn tell_what_becomes(&self) {
        let Some(held) = &self.held else { return };
        let (mut held, now) = (lock(held), super::state::holds_autonomy_back());
        if *held != now {
            *held = now;
            self.ask.say_again("autonomy", json!(question_in_full_autonomy(now)));
        }
    }

    /// The answers, and how many questions they cover.
    fn settle(&self, end: End) -> Result<(String, usize), String> {
        let line = match end {
            End::Away | End::Freed => return Ok((String::new(), 0)),
            End::Stopped => return Err("Interrupted by user.".to_string()),
            End::Answered(line) => line,
        };
        if choice(&line) == "stop" {
            super::interrupt();
            return Err("Interrupted by user.".to_string());
        }
        if turned_down(&line) {
            return Err(DISMISSED.to_string());
        }
        let answers: Vec<(String, String, String)> = self
            .all
            .iter()
            .enumerate()
            .map(|(at, q)| {
                let answer = &line["answers"][at];
                let other = answer["other"].as_str().unwrap_or("").trim();
                let mut picked = labels(answer);
                if !q.multi {
                    picked.truncate(1);
                }
                if !other.is_empty() && (q.multi || picked.is_empty()) {
                    picked.push(other);
                }
                let picked = if picked.is_empty() { "(no answer)".to_string() } else { picked.join(", ") };
                (q.header.clone(), q.question.clone(), picked)
            })
            .collect();
        Ok((format_answers(&answers), answers.len()))
    }
}

impl Prompter for LivePrompter {
    fn ask_permission(&self, tool: &str, input: &Value, reason: &str) -> PermissionChoice {
        permission_now(PermissionAsk { asker: Asker::default(), tool, input, reason, while_there: false, judge: None })
    }

    fn ask_subagent_permission(&self, agent: &str, tool: &str, input: &Value, reason: &str) -> PermissionChoice {
        permission_now(PermissionAsk { asker: Asker { call: "", helper: Some((agent, "")) }, tool, input, reason, while_there: false, judge: None })
    }

    fn ask_permission_while_there(&self, agent: Option<&str>, tool: &str, input: &Value, reason: &str) -> PermissionChoice {
        permission_now(PermissionAsk { asker: Asker { call: "", helper: agent.map(|agent| (agent, "")) }, tool, input, reason, while_there: true, judge: None })
    }

    fn ask_question(&self, questions: &Value) -> Result<String, String> {
        let open = Questions::open(Asker::default(), questions)?;
        open.settle(open.ask.wait(None)).map(|(answers, _)| answers)
    }

    fn ask_question_unless(&self, questions: &Value, gone: &dyn Fn() -> bool) -> Result<(String, usize), String> {
        let open = Questions::open(Asker::default(), questions)?;
        open.settle(open.ask.wait(Some(&|| gone().then_some(End::Away))))
    }

    fn permission<'a>(&'a self, ask: PermissionAsk<'a>) -> BoxFuture<'a, PermissionChoice> {
        Box::pin(async move {
            let open = Permission::open(&ask);
            let end = open.ask.answered(Some(&|| open.unanswered(&ask))).await;
            open.settle(end)
        })
    }

    fn permission_now(&self, ask: PermissionAsk<'_>) -> PermissionChoice {
        permission_now(ask)
    }

    fn questions<'a>(&'a self, asker: Asker<'a>, questions: &'a Value, gone: &'a (dyn Fn() -> bool + Send + Sync)) -> BoxFuture<'a, Result<(String, usize), String>> {
        Box::pin(async move {
            let open = Questions::open(asker, questions)?;
            let ends = || {
                let end = gone().then(|| if super::state::nothing_waits() { End::Freed } else { End::Away });
                if end.is_none() {
                    open.tell_what_becomes();
                }
                end
            };
            let end = open.ask.answered(Some(&ends)).await;
            open.settle(end)
        })
    }
}

// ── What a program wants typed ──────────────────────────────────────────

pub(crate) enum Typed {
    Text(String),
    /// Named keys, as the Terminal tool takes them.
    Keys(Vec<String>),
    /// They closed it.
    Closed,
    Stopped,
}

fn typed(line: &Value) -> Option<Typed> {
    let keys = || line["keys"].as_array()?.iter().map(|key| key.as_str().map(str::to_string)).collect::<Option<Vec<_>>>();
    match choice(line) {
        "deny" => Some(Typed::Closed),
        "stop" => Some(Typed::Stopped),
        _ => line["text"].as_str().map(|text| Typed::Text(text.to_string())).or_else(|| keys().filter(|keys| !keys.is_empty()).map(Typed::Keys)),
    }
}

/// `program` waits for something typed, for the Terminal tool or in a command
/// of the person's own (`!`), which is no call. `screen` is what it shows; `secret`:
/// what is typed is not to be seen. The answer goes to the caller alone.
pub(crate) async fn type_in(ctx: &ToolContext, program: &str, prompt: &str, screen: &str, secret: bool) -> Typed {
    let helper = (ctx.depth > 0).then(|| {
        let helpers = lock(&ctx.state.subagents);
        helpers.iter().find(|a| a.id == ctx.session_id).map(|a| a.agent_type.clone()).unwrap_or_default()
    });
    let event = json!({
        "kind": "input",
        "agent": helper,
        "agent_id": helper.as_ref().map(|_| &ctx.session_id),
        "tool": (!ctx.call.is_empty()).then_some("Terminal"),
        "tool_use_id": (!ctx.call.is_empty()).then_some(&ctx.call),
        "title": format!("{} waits for you", plain(program)),
        "prompt": plain(prompt),
        "text": if screen.trim().is_empty() { String::new() } else { page::code("", screen) },
        "secret": secret,
    });
    let _waiting = crate::attention::question_waiting(prompt);
    let known = |keys: &[String]| keys.iter().all(|key| crate::tools::terminal::encode_key(key, false).is_some());
    let ask = Ask::open(event, helper.is_some(), move |line| match typed(line) {
        Some(Typed::Keys(keys)) => known(&keys),
        typed => typed.is_some(),
    });
    match ask.answered(None).await {
        End::Answered(line) => match typed(&line) {
            Some(Typed::Stopped) | None => {
                super::interrupt();
                Typed::Stopped
            }
            Some(typed) => typed,
        },
        _ => Typed::Stopped,
    }
}

// ── The choices of commands ─────────────────────────────────────────────

fn given_up(spec: &SelectSpec) -> Option<End> {
    spec.give_up.is_some_and(|gone| gone()).then_some(End::Away)
}

/// The name each row is answered by: its label, with more where two rows
/// have the same.
fn names(choices: &[Choice]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for choice in choices {
        let label = plain(&choice.label);
        let label = label.strip_suffix(&format!(" {}", theme::glyph::CHECK)).unwrap_or(&label).to_string();
        let mut name = label.clone();
        if names.contains(&name) {
            if let Some(about) = &choice.description {
                name = format!("{label} · {}", plain(about));
            }
        }
        let mut count = 2;
        while names.contains(&name) {
            name = format!("{label} ({count})");
            count += 1;
        }
        names.push(name);
    }
    names
}

/// A list to choose from, as a question; one line to fill in, as an input.
pub(crate) fn pick(spec: &SelectSpec) -> SelectOutcome {
    if let ([only], false) = (spec.choices.as_slice(), spec.multi) {
        if let Some(input) = &only.input {
            return fill_in(spec, only, input);
        }
    }
    let names = names(&spec.choices);
    let options: Vec<Value> = spec
        .choices
        .iter()
        .zip(&names)
        .map(|(choice, name)| {
            let mut option = json!({"label": name, "description": choice.description.as_deref().map(plain).unwrap_or_default()});
            if plain(&choice.label).ends_with(theme::glyph::CHECK) {
                option["current"] = json!(true);
            }
            if choice.closes {
                option["closes"] = json!(true);
            }
            if let Some(input) = &choice.input {
                option["input"] = json!({"placeholder": input.placeholder, "secret": input.secret});
            }
            option
        })
        .collect();
    let editable = spec.choices.iter().position(|choice| choice.input.is_some());
    let title = spec.title.as_deref().map(plain).unwrap_or_default();
    let question = spec.question.as_deref().map_or_else(|| title.clone(), plain);
    let mut event = json!({
        "kind": "question",
        "agent": null,
        "questions": [{"header": title, "question": question, "options": options, "multi": spec.multi, "other": editable.is_some()}],
    });
    if let Some(body) = &spec.body {
        event["text"] = json!(page::words(&body(super::COLUMNS).join("\n")));
    }
    let multi = spec.multi;
    let read = move |line: &Value| -> Option<SelectOutcome> {
        let answer = &line["answers"][0];
        let text = answer["other"].as_str().unwrap_or("").to_string();
        let mut indices: Vec<usize> = labels(answer).iter().map(|label| names.iter().position(|name| name == label)).collect::<Option<_>>()?;
        if let Some(editable) = editable.filter(|at| !text.trim().is_empty() && (multi || indices.is_empty()) && !indices.contains(at)) {
            indices.push(editable);
        }
        indices.sort_unstable();
        indices.dedup();
        if multi {
            return line["answers"].is_array().then_some(SelectOutcome::Multi { indices, text });
        }
        indices.first().map(|&index| SelectOutcome::Chosen { index, text })
    };
    let read = std::sync::Arc::new(read);
    let fits = read.clone();
    let ask = Ask::open(event, false, move |line| turned_down(line) || fits(line).is_some());
    match ask.wait(Some(&|| given_up(spec))) {
        End::Away | End::Freed => SelectOutcome::GaveUp,
        End::Stopped => SelectOutcome::Interrupted,
        End::Answered(line) if choice(&line) == "stop" => {
            super::interrupt();
            SelectOutcome::Interrupted
        }
        End::Answered(line) if turned_down(&line) => SelectOutcome::Cancelled,
        End::Answered(line) => read(&line).unwrap_or(SelectOutcome::Cancelled),
    }
}

/// A clearer wording of a message before it is sent: which of `choices`, or
/// none, and it is not sent. `polished` and `typed` are both texts whole.
pub(crate) fn polished((title, question): (&str, &str), choices: &[(String, String)], polished: &str, typed: &str) -> Option<usize> {
    let options: Vec<Value> = choices.iter().map(|(label, about)| json!({"label": label, "description": about})).collect();
    let event = json!({
        "kind": "question",
        "agent": null,
        "about": "polish",
        "text": page::words(polished),
        "polished": polished,
        "original": typed,
        "questions": [{"header": title, "question": question, "options": options, "multi": false, "other": false}],
    });
    let names: Vec<String> = choices.iter().map(|(label, _)| label.clone()).collect();
    let read = move |line: &Value| labels(&line["answers"][0]).first().and_then(|label| names.iter().position(|name| name == label));
    let fits = read.clone();
    let ask = Ask::open(event, false, move |line| turned_down(line) || fits(line).is_some());
    match ask.wait(None) {
        End::Answered(line) if choice(&line) == "stop" => {
            super::interrupt();
            None
        }
        End::Answered(line) if !turned_down(&line) => read(&line),
        _ => None,
    }
}

fn fill_in(spec: &SelectSpec, only: &Choice, input: &crate::select::ChoiceInput) -> SelectOutcome {
    let title = spec.title.as_deref().map(plain).unwrap_or_default();
    let mut event = json!({
        "kind": "input",
        "agent": null,
        "title": title,
        "prompt": spec.question.as_deref().map_or_else(|| title.clone(), plain),
        "said": only.description.as_deref().map(plain).unwrap_or_default(),
        "placeholder": input.placeholder,
        "secret": input.secret,
    });
    if let Some(body) = &spec.body {
        event["text"] = json!(page::words(&body(super::COLUMNS).join("\n")));
    }
    let ask = Ask::open(event, false, |line| turned_down(line) || line["text"].is_string());
    match ask.wait(Some(&|| given_up(spec))) {
        End::Away | End::Freed => SelectOutcome::GaveUp,
        End::Stopped => SelectOutcome::Interrupted,
        End::Answered(line) if choice(&line) == "stop" => {
            super::interrupt();
            SelectOutcome::Interrupted
        }
        End::Answered(line) if turned_down(&line) => SelectOutcome::Cancelled,
        End::Answered(line) => SelectOutcome::Chosen { index: 0, text: line["text"].as_str().unwrap_or("").to_string() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_is_what_an_answer_says_and_nothing_else() {
        assert!(matches!(typed(&json!({"text": ""})), Some(Typed::Text(text)) if text.is_empty()));
        assert!(matches!(typed(&json!({"keys": ["ctrl+c"]})), Some(Typed::Keys(keys)) if keys == ["ctrl+c"]));
        assert!(matches!(typed(&json!({"choice": "deny", "text": "x"})), Some(Typed::Closed)));
        for nothing in [json!({}), json!({"keys": []}), json!({"keys": [1]}), json!({"choice": "allow"})] {
            assert!(typed(&nothing).is_none(), "{nothing}");
        }
    }

    #[test]
    fn the_mouse_they_share_is_asked_for_by_name() {
        let takes = |input: Value| takes_the_mouse("Computer", &input);
        assert_eq!(takes(json!({"action": "click", "target": "Save", "by": "shared", "program": ["Mail", MOUSE]})).as_deref(), Some("Mail"));
        assert_eq!(takes(json!({"action": "batch", "steps": ["state", {"action": "key", "by": "shared"}]})).as_deref(), Some(""));
        assert!(takes(json!({"action": "click", "by": "mouse", "program": "Mail"})).is_none());
        assert!(takes_the_mouse("Browser", &json!({"by": "shared"})).is_none());
    }

    #[test]
    fn rows_with_one_label_have_two_names() {
        let rows = [Choice::new(format!("fast {}", theme::glyph::CHECK)), Choice::new("fast").describe("remote"), Choice::new("fast")];
        assert_eq!(names(&rows), ["fast", "fast · remote", "fast (2)"]);
    }
}
