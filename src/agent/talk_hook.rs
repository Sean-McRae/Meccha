//! The agent loop's side of Talk: binding the root of a live mission as
//! the steward, live delivery before each model call, applying what the
//! human pressed elsewhere (held approvals, overrules), routing `@name`
//! steers, and run accounting at the end of a turn.

use super::*;
use crate::talk::{self, Data, Message as TalkMessage, Presence};

/// What the user pressing an action came to.
#[derive(Debug, Default)]
pub struct UserPress {
    /// One line for the user.
    pub line: String,
    /// For the agent's conversation, when it should hear of it.
    pub note: Option<String>,
    /// The note asks it to redo work (an overrule): run a turn.
    pub redo: bool,
    pub ok: bool,
    /// A held action's output, when it ran.
    pub output: String,
}

/// Throttle for quiet-thread reminders (they are checked from storage).
static LAST_NUDGE_CHECK: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

impl Agent {
    /// This session's binding, when it is to this project's store (a
    /// session id reused elsewhere never borrows another project's).
    fn own_binding(&self) -> Option<talk::Binding> {
        talk::binding(&self.session_id).filter(|b| b.store == talk::store_for(&self.runtime.cwd))
    }

    fn mission_live(&self) -> bool {
        self.state.mission.lock().unwrap().as_ref().is_some_and(|m| m.is_live())
    }

    /// This agent's identity on Talk: its binding, or for the root agent of
    /// a live mission the steward (bound on first use).
    pub(crate) fn talk_binding(&self) -> Option<talk::Binding> {
        if let Some(b) = self.own_binding() {
            return Some(b);
        }
        if self.depth == 0 && (self.mission_live() || self.state.daemon.in_daemon()) {
            let store = talk::store_for(&self.runtime.cwd);
            talk::ensure_steward(&store, &self.session_id);
            if self.interactive {
                if let Some(b) = talk::binding(&self.session_id) {
                    talk::bind(crate::mission::MAIN, &store, &b.name);
                }
            }
            return talk::binding(&self.session_id);
        }
        None
    }

    /// Whether this agent is offered the Talk tool (no binding, no tool:
    /// ordinary turns and blind agents never see it).
    pub(crate) fn talk_offered(&self) -> bool {
        if self.depth > 0 && self.state.org.is_blind(&self.session_id) {
            return false;
        }
        self.own_binding().is_some() || (self.depth == 0 && (self.mission_live() || self.state.daemon.in_daemon()))
    }

    pub(crate) fn talk_context_lines(&self) -> Option<String> {
        if !self.talk_offered() {
            return None;
        }
        let name = self.own_binding().map(|b| b.name).unwrap_or_else(|| talk::STEWARD.to_string());
        Some(talk::conduct_lines(&name))
    }

    /// Is something new addressed to this agent that this run has not got?
    pub(crate) fn talk_has_new(&self) -> bool {
        let Some(me) = self.own_binding() else { return false };
        let run = talk::deliver::run_id(&self.session_id);
        talk::deliver::has_new_for(&me.store, &me.name, &run)
    }

    /// Live delivery, before each model call: every new item in one block.
    pub(crate) async fn inject_talk(&mut self, tx: &Option<UnboundedSender<AgentEvent>>) -> bool {
        let Some(me) = self.talk_binding() else { return false };
        let run = talk::deliver::run_id(&self.session_id);
        let _ = me.store.claim(&me.name, &self.session_id, false);
        let _ = me.store.set_presence(&me.name, &self.session_id, Presence::Working);
        if self.depth == 0 {
            self.talk_housekeeping(tx, &me).await;
        }
        let items = me.store.deliverable(&me.name, &run);
        if items.is_empty() {
            return false;
        }
        let ids: Vec<talk::MsgId> = items.iter().map(|i| i.msg.id).collect();
        let _ = me.store.mark_delivered(&me.name, &ids, &run);
        let human = |author: &str| me.store.read(|f| f.kind_of(author) == talk::Kind::Human);
        let mut auto_ack: Vec<talk::MsgId> = Vec::new();
        let mut rest: Vec<talk::InboxItem> = Vec::new();
        let mut findings: Vec<talk::InboxItem> = Vec::new();
        for item in items {
            let m = &item.msg;
            if matches!(m.data, Some(Data::Steer)) && human(&m.author) {
                self.apply_steer(tx, &m.text);
                auto_ack.push(m.id);
                continue;
            }
            if self.depth == 0 && human(&m.author) {
                if let Some((qid, answer)) = self.answer_in(&me.store, m) {
                    match self.deliver_answer(&qid, &answer) {
                        Ok(text) => {
                            if !crate::mission::acknowledged(&me.store, m.id) {
                                self.emit_tx(tx, AgentEvent::Notice(format!("Answered {qid} · {}", self.answer_given(&qid, &answer))));
                            }
                            self.push_message(tx, crate::provider::Message::from_person(text, answer));
                            auto_ack.push(m.id);
                            continue;
                        }
                        Err(err) => self.emit_tx(tx, AgentEvent::Notice(format!("Answer not applied: {err:#}"))),
                    }
                }
            }
            // Its own record of a held action it was told about when it ran
            // or was denied.
            if matches!(m.data, Some(Data::Resolved { .. })) && crate::mission::acknowledged(&me.store, m.id) {
                auto_ack.push(m.id);
                continue;
            }
            if matches!(m.data, Some(Data::Finding { .. })) {
                auto_ack.push(m.id);
                findings.push(item);
                continue;
            }
            if m.data.as_ref().is_some_and(Data::needs_no_reply) {
                auto_ack.push(m.id);
            }
            rest.push(item);
        }
        if !findings.is_empty() {
            let text = talk::deliver::findings_block(&findings);
            self.push_harness_message(tx, text);
        }
        if !rest.is_empty() {
            let from: Vec<String> = {
                let mut v: Vec<String> = rest.iter().map(|i| format!("@{}", i.msg.author)).collect();
                v.dedup();
                v
            };
            let text = talk::deliver::inbox_block(&me.store, &me.name, &rest);
            self.emit_tx(tx, AgentEvent::Notice(format!("Talk ▸ {} new for @{} from {}", rest.len(), me.name, from.join(", "))));
            let said: Vec<&str> = rest.iter().filter(|i| human(&i.msg.author)).map(|i| i.msg.text.trim()).collect();
            self.push_message(tx, crate::provider::Message::from_person(text, said.join("\n\n")));
        }
        // In the conversation now (persisted): what needs no reply is done.
        for id in auto_ack {
            let _ = me.store.ack(&me.name, id);
        }
        true
    }

    /// A human's reply in a question's thread is the answer to it.
    fn answer_in(&self, store: &talk::Store, m: &TalkMessage) -> Option<(String, String)> {
        if let Some(Data::Answer { question, answer }) = &m.data {
            return Some((question.clone(), answer.clone()));
        }
        if m.data.is_some() || m.is_top() {
            return None;
        }
        let top = store.message(m.thread)?;
        let Some(Data::Ask { question }) = top.data else { return None };
        let known = self.state.mission.lock().unwrap().as_ref().is_some_and(|mi| mi.ext.questions.iter().any(|q| q.id == question.id && q.asked_at == question.asked_at && (q.is_pending() || q.status == "decided")));
        known.then(|| (question.id.clone(), m.text.trim().to_string()))
    }

    /// The root's chores on Talk: quiet reminders, starting identities a
    /// message waits on, and acting on what the human pressed elsewhere.
    async fn talk_housekeeping(&mut self, tx: &Option<UnboundedSender<AgentEvent>>, me: &talk::Binding) {
        let due = {
            let mut last = LAST_NUDGE_CHECK.lock().unwrap_or_else(|p| p.into_inner());
            let due = last.map(|t| t.elapsed().as_secs() >= 30).unwrap_or(true);
            if due {
                *last = Some(Instant::now());
            }
            due
        };
        if due {
            let _ = me.store.due_nudges(self.runtime.loaded.settings.talk.nudge_secs());
        }
        if self.mission_live() {
            let started = talk::deliver::spawn_wanted(&self.tool_context(), &me.store);
            if !started.is_empty() {
                self.emit_tx(tx, AgentEvent::Notice(format!("Talk ▸ started {} for the messages waiting on {}", started.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(", "), if started.len() == 1 { "it" } else { "them" })));
            }
        }
        self.apply_pressed(tx, &me.store).await;
    }

    /// Held approvals and decision overrules pressed outside this process
    /// (the CLI, the daemon socket, another terminal) and not acted on yet.
    async fn apply_pressed(&mut self, tx: &Option<UnboundedSender<AgentEvent>>, store: &talk::Store) {
        let pending = talk::unresolved_presses(store);
        for (m, action) in pending {
            match &m.data {
                Some(Data::Held { action: held }) => {
                    let ours = self.state.mission.lock().unwrap().as_ref().is_some_and(|mi| mi.ext.held.iter().any(|h| h.id == held.id && h.status == "pending"));
                    if !ours {
                        continue;
                    }
                    if action == crate::mission::ALWAYS {
                        self.allow_like_held(&held.id);
                    }
                    let approve = action != "deny";
                    match self.resolve_held_action(&held.id, approve).await {
                        Some((note, _, ok)) => {
                            // A denial confirmed on screen when it was given
                            // needs no second line; what an approval did does.
                            let what = crate::theme::truncate_visible(held.summary.trim_matches('`'), 60);
                            let line = match (approve, ok) {
                                (true, true) => Some(format!("Approved · ran {what}")),
                                (true, false) => Some(format!("Approved · it did not succeed · {what}")),
                                _ => (!crate::mission::acknowledged(store, m.id)).then(|| format!("Denied · {what}")),
                            };
                            if let Some(line) = line {
                                self.emit_tx(tx, AgentEvent::Notice(line));
                            }
                            self.push_harness_message(tx, note);
                        }
                        None => {
                            // The held call is gone (its session was cleared):
                            // say so once instead of trying again.
                            if let Some(mission) = self.state.mission.lock().unwrap().as_mut() {
                                crate::mission::resolve_held(mission, &held.id, false, "the held call was no longer on record");
                            }
                            let _ = self.persist_harness_state();
                            let _ = talk::post_resolved(store, &m, &action, &format!("{} could not be applied: the held call is no longer on record. Nothing ran.", held.id), true);
                        }
                    }
                }
                Some(Data::Decision { record }) => {
                    let ours = self.state.mission.lock().unwrap().as_ref().is_some_and(|mi| mi.ext.decisions.iter().any(|d| d.id == record.id && d.overruled.is_empty()));
                    if !ours {
                        continue;
                    }
                    if action == "keep" {
                        if let Some(mi) = self.state.mission.lock().unwrap().as_mut() {
                            if let Some(d) = mi.ext.decisions.iter_mut().find(|d| d.id == record.id) {
                                d.seen = true;
                            }
                        }
                        let _ = talk::post_resolved(store, &m, "keep", &format!("You kept {} ({}).", record.id, record.decision), true);
                    } else {
                        match self.overrule(&record.id, &action) {
                            Ok(text) => {
                                let _ = talk::post_resolved(store, &m, &action, &format!("You overruled {}: \"{action}\" instead of \"{}\". Rolled back to its checkpoint; Meccha redoes the work.", record.id, record.decision), true);
                                self.emit_tx(tx, AgentEvent::Notice(format!("Overruled {} · {action}", record.id)));
                                self.push_harness_message(tx, text);
                            }
                            Err(err) => {
                                let _ = talk::post_resolved(store, &m, &action, &format!("Could not overrule {}: {err:#}", record.id), false);
                            }
                        }
                    }
                    let _ = self.persist_harness_state();
                }
                _ => {}
            }
        }
    }

    /// "Allow for this mission" on held action `id`: calls like it run too.
    /// Nothing for a call that is approved one at a time.
    pub fn allow_like_held(&self, id: &str) {
        let pending = crate::daemon::held::pending(&self.root_session_dir());
        if let Some(h) = pending.iter().find(|h| h.id == id && !h.reach.for_call(&h.tool, &h.input, &self.runtime.cwd).is_once()) {
            self.allow_for_mission(&h.tool, &h.input);
        }
    }

    /// Approve (run it now, as the user) or deny a held action. Returns the
    /// note for the agent, the output, and whether it ran cleanly. Posts
    /// the outcome in the held action's thread.
    pub async fn resolve_held_action(&mut self, id: &str, approve: bool) -> Option<(String, String, bool)> {
        let root = self.root_session_dir();
        let pending: Vec<crate::daemon::held::HeldAction> = crate::daemon::held::pending(&root).into_iter().chain(crate::daemon::held::pending(&self.session_dir)).collect();
        let id = crate::daemon::held::named(pending.iter().map(|h| h.id.as_str()), id)?;
        let h = pending.into_iter().find(|h| h.id == id)?;
        // Approval answers the question it was held for, nothing more
        // (security, V10): deny rules and PreToolUse hooks are checked again
        // now, wherever it was pressed (/inbox, /mission, the CLI). A refusal
        // is final: it does not run, and the agent is told why.
        let refused = if approve { crate::daemon::held::recheck(&self.permissions, &self.runtime.hooks, &self.session_id, &h).await.err() } else { None };
        let status = if approve && refused.is_none() { "approved" } else { "rejected" };
        crate::daemon::held::resolve(&root, &h.id, status);
        if root != self.session_dir {
            crate::daemon::held::resolve(&self.session_dir, &h.id, status);
        }
        let (result, ok) = match (&refused, approve) {
            (Some(reason), _) => (format!("Not run: Meccha checked it again before running it and refused ({reason})."), false),
            (None, true) => {
                let outcome = crate::tools::execute_tool(&self.tool_context(), &h.tool, &h.input).await;
                (outcome.output.clone(), !outcome.is_error)
            }
            (None, false) => (String::new(), true),
        };
        let approve = approve && refused.is_none();
        if let Some(reason) = &refused {
            if let Some(mission) = self.state.mission.lock().unwrap().as_mut() {
                crate::mission::resolve_held(mission, &h.id, false, &result);
            }
            let _ = self.persist_harness_state();
            let store = talk::store_for(&self.runtime.cwd);
            if let Some(m) = talk::held_message(&store, &h.id) {
                if !store.read(|f| f.pressed.contains_key(&m.id)) {
                    let _ = store.press(m.id, "approve", talk::YOU);
                }
                if let Ok(id) = talk::post_resolved(&store, &m, "approve", &format!("Approved by you, but not run: Meccha checked it again and refused ({reason})."), true) {
                    crate::mission::acknowledge(&store, id);
                }
            }
            let note = format!(
                "<held-action id=\"{}\" status=\"refused\">\nThe user approved {} {}({}), but Meccha checked it again before running it and refused: {reason}. It did not run; do not retry it. {}\n</held-action>",
                h.id, h.id, h.tool, h.target, crate::ui::DENIAL_GUIDANCE
            );
            return Some((note, result, false));
        }
        if let Some(mission) = self.state.mission.lock().unwrap().as_mut() {
            crate::mission::resolve_held(mission, &h.id, approve, &result);
        }
        let _ = self.persist_harness_state();
        let store = talk::store_for(&self.runtime.cwd);
        if let Some(m) = talk::held_message(&store, &h.id) {
            let pressed = store.read(|f| f.pressed.contains_key(&m.id));
            if !pressed {
                let _ = store.press(m.id, if approve { "approve" } else { "deny" }, talk::YOU);
            }
            let outcome = if approve {
                format!("Approved by you · Meccha ran it ({}).\n{}", if ok { "it succeeded" } else { "it failed" }, crate::tools::truncate_text(&result, 400))
            } else {
                "Denied by you · it will not run.".to_string()
            };
            if let Ok(id) = talk::post_resolved(&store, &m, if approve { "approve" } else { "deny" }, &outcome, true) {
                crate::mission::acknowledge(&store, id);
            }
        }
        let note = if approve {
            format!(
                "<held-action id=\"{}\" status=\"approved\">\nThe user approved {} {}({}); Meccha ran it for them ({}).\n{}\n</held-action>",
                h.id,
                h.id,
                h.tool,
                h.target,
                if ok { "it succeeded" } else { "it failed" },
                crate::tools::truncate_text(&result, 2000)
            )
        } else {
            format!("<held-action id=\"{}\" status=\"denied\">\nThe user denied {} {}({}). It will not run; do not retry it. {}\n</held-action>", h.id, h.id, h.tool, h.target, crate::ui::DENIAL_GUIDANCE)
        };
        Some((note, result, ok))
    }

    /// During a live mission: a typed `@name …` goes to that identity as a
    /// new `#mission` thread instead of steering the root, and other steers
    /// are recorded in Talk (already delivered, so acked for the agent).
    pub(crate) fn route_talk_steers(&mut self, messages: Vec<String>, tx: &Option<UnboundedSender<AgentEvent>>) -> Vec<String> {
        if messages.is_empty() {
            return messages;
        }
        let Some(me) = self.talk_binding() else { return messages };
        let mut out = Vec::new();
        for text in messages {
            let trimmed = text.trim();
            if self.depth == 0 {
                if let Some(rest) = trimmed.strip_prefix('@') {
                    let (name, body) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                    let known = name != me.name && (me.store.identity(name).is_some() || self.runtime.agents.contains_key(name));
                    if known && !body.trim().is_empty() {
                        if me.store.identity(name).is_none() {
                            if let Some(def) = self.runtime.agents.get(name) {
                                let mut ident = talk::Identity::agent(name, &def.description, talk::YOU);
                                ident.specialist = def.name.clone();
                                ident.scope = def.scope.clone();
                                let _ = me.store.join(ident);
                            }
                        }
                        match me.store.post(talk::Post { author: talk::YOU.into(), channel: "mission".into(), text: body.trim().to_string(), to: vec![name.to_string()], ..Default::default() }) {
                            Ok(p) => self.emit_tx(tx, AgentEvent::Notice(format!("Sent to @{name} · t{} · /inbox shows the reply", p.msg.thread))),
                            Err(err) => self.emit_tx(tx, AgentEvent::Notice(format!("Not sent to @{name}: {err:#}"))),
                        }
                        continue;
                    }
                }
            }
            if !trimmed.is_empty() {
                if let Ok(m) = talk::post_steer(&me.store, &me.name, trimmed) {
                    let _ = me.store.ack(&me.name, m.id);
                }
            }
            out.push(text);
        }
        out
    }

    /// A finished mission needs no answers: its open questions close, here
    /// and on Talk. (A held action stays: approving it still does something.)
    fn close_moot_questions(&self) {
        if self.depth != 0 {
            return;
        }
        let open = match self.state.mission.lock().unwrap().as_mut() {
            Some(m) if m.status == "done" => crate::mission::close_questions(m),
            _ => return,
        };
        if open.is_empty() {
            return;
        }
        let _ = self.persist_harness_state();
        let store = talk::store_for(&self.runtime.cwd);
        for q in open.iter().filter(|_| store.exists()) {
            if let Some(m) = talk::question_thread(&store, &q.id, &q.asked_at).and_then(|t| store.message(t)) {
                let _ = talk::post_resolved(&store, &m, "closed", "The mission finished; this no longer needs an answer.", true);
                // Nothing in it is news to the user.
                let _ = store.ack_thread(talk::YOU, m.thread);
            }
        }
    }

    /// End of a turn: account for what this run was given (retry once,
    /// then undelivered, with one notification per failure streak) and
    /// record presence.
    pub(crate) fn talk_turn_end(&mut self, subtype: &str) {
        self.close_moot_questions();
        let Some(me) = self.own_binding() else {
            talk::deliver::take_run(&self.session_id);
            return;
        };
        let run = talk::deliver::take_run(&self.session_id);
        let failure = match subtype {
            "success" | "interrupted" => None,
            "error_max_turns" => Some("turn limit".to_string()),
            other => Some(other.trim_start_matches("error_").replace('_', " ")),
        };
        if let Some(run) = run {
            let before = me.store.read(|f| f.presence(&me.name));
            if let Ok(undelivered) = me.store.end_run(&me.name, &run, failure.as_deref()) {
                if !undelivered.is_empty() && before != Presence::Unreachable {
                    crate::daemon::notify::notify(
                        crate::daemon::notify::Kind::Escalation,
                        "Meccha: messages undelivered",
                        &format!("@{} was given {} message{} in two runs and never handled them · /inbox redeliver {}", me.name, undelivered.len(), if undelivered.len() == 1 { "" } else { "s" }, me.name),
                    );
                }
            }
        }
        let parked = crate::daemon::should_park(&self.state, self.depth, true);
        let _ = me.store.set_presence(&me.name, &self.session_id, if parked { Presence::Parked } else { Presence::Idle });
        // The mission ended: ordinary turns get no Talk.
        if self.depth == 0 && !self.mission_live() && !self.state.daemon.in_daemon() {
            talk::unbind(&self.session_id);
            if self.interactive {
                talk::unbind(crate::mission::MAIN);
            }
        }
    }

    /// The user answered question `qid` (from `/answer` or `/inbox`):
    /// applied now and recorded in the question's thread, acked for the
    /// asker so it is not applied twice.
    pub fn answer_from_user(&mut self, qid: &str, answer: &str) -> Result<String> {
        let text = self.deliver_answer(qid, answer)?;
        let q = self.state.mission.lock().unwrap().as_ref().and_then(|mi| mi.ext.questions.iter().rev().find(|q| q.id.eq_ignore_ascii_case(qid)).cloned());
        let store = talk::store_for(&self.runtime.cwd);
        if let (true, Some(q)) = (store.exists(), q) {
            if let Ok(Some(m)) = talk::post_answer(&store, &q, answer) {
                if let Some(asker) = store.message(m.thread).map(|t| t.author) {
                    let _ = store.ack(&asker, m.id);
                }
            }
        }
        Ok(text)
    }

    /// The answer on record for question `qid`: the option the person
    /// picked by number or label, else `said`.
    pub fn answer_given(&self, qid: &str, said: &str) -> String {
        let guard = self.state.mission.lock().unwrap();
        let q = guard.as_ref().and_then(|m| m.ext.questions.iter().rev().find(|q| q.id.eq_ignore_ascii_case(qid)));
        q.and_then(|q| q.option_named(said)).unwrap_or_else(|| said.trim().to_string())
    }

    /// Record an overrule made outside Talk (`/mission overrule`) on the
    /// decision's message, once.
    pub fn overrule_on_talk(&self, decision: &str, answer: &str) {
        let store = talk::store_for(&self.runtime.cwd);
        if !store.exists() {
            return;
        }
        if let Some(m) = talk::decision_message(&store, decision) {
            let pressed = store.read(|f| f.pressed.contains_key(&m.id));
            if !pressed {
                let action = m.actions.iter().find(|a| a.id.eq_ignore_ascii_case(answer)).map(|a| a.id.clone()).unwrap_or_else(|| answer.to_string());
                let _ = store.press(m.id, &action, talk::YOU);
            }
            let _ = talk::post_resolved(&store, &m, answer, &format!("You overruled {decision}: \"{answer}\". Rolled back to its checkpoint; Meccha redoes the work."), true);
        }
    }

    /// The user pressed `action` on message `msg` (`/inbox`): a held action
    /// runs or is denied now, a decision is kept or overruled, a question
    /// is answered; anything else is recorded for whoever it is for.
    pub async fn press_from_user(&mut self, msg: talk::MsgId, action: &str) -> Result<UserPress> {
        let store = talk::store_for(&self.runtime.cwd);
        let m = store.message(msg).ok_or_else(|| anyhow!("no message m{msg}"))?;
        let a = action.trim();
        match &m.data {
            Some(Data::Held { action: held }) => {
                let approve = match a.to_ascii_lowercase().as_str() {
                    "approve" | "yes" | "run" | "ok" => true,
                    crate::mission::ALWAYS if m.actions.iter().any(|x| x.id == crate::mission::ALWAYS) => {
                        self.allow_like_held(&held.id);
                        true
                    }
                    "deny" | "no" | "reject" => false,
                    other => return Err(anyhow!("{} takes approve or deny (got \"{other}\")", held.id)),
                };
                let ours = self.state.mission.lock().unwrap().as_ref().is_some_and(|mi| mi.ext.held.iter().any(|h| h.id == held.id && h.status == "pending"));
                if ours {
                    if let Some((note, output, ok)) = self.resolve_held_action(&held.id, approve).await {
                        let line = match (approve, ok) {
                            (true, true) => format!("Approved {} · ran it", held.id),
                            (true, false) if output.starts_with("Not run: ") => format!("{} cannot run · {}", held.id, output.trim_start_matches("Not run: ")),
                            (true, false) => format!("Approved {} · it failed", held.id),
                            _ => format!("Denied {}", held.id),
                        };
                        return Ok(UserPress { line, note: Some(note), ok, output, ..Default::default() });
                    }
                }
                store.press(m.id, if approve { "approve" } else { "deny" }, talk::YOU)?;
                Ok(UserPress { line: format!("{} {} · the mission that held it applies it at its next step", if approve { "Approved" } else { "Denied" }, held.id), ok: true, ..Default::default() })
            }
            Some(Data::Decision { record }) => {
                if a.eq_ignore_ascii_case("keep") {
                    store.press(m.id, "keep", talk::YOU)?;
                    if let Some(mi) = self.state.mission.lock().unwrap().as_mut() {
                        if let Some(d) = mi.ext.decisions.iter_mut().find(|d| d.id == record.id) {
                            d.seen = true;
                        }
                    }
                    let _ = self.persist_harness_state();
                    let _ = talk::post_resolved(&store, &m, "keep", &format!("You kept {} ({}).", record.id, record.decision), true);
                    return Ok(UserPress { line: format!("Kept {} · {}", record.id, record.decision), ok: true, ..Default::default() });
                }
                let option = a
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| record.options.get(n.wrapping_sub(1)).cloned())
                    .or_else(|| record.options.iter().find(|o| o.eq_ignore_ascii_case(a)).cloned())
                    .ok_or_else(|| anyhow!("{} has no option \"{a}\" (keep, or one of: {})", record.id, record.options.join(", ")))?;
                let ours = self.state.mission.lock().unwrap().as_ref().is_some_and(|mi| mi.ext.decisions.iter().any(|d| d.id == record.id && d.overruled.is_empty()));
                store.press(m.id, &option, talk::YOU)?;
                if !ours {
                    return Ok(UserPress { line: format!("Overruled {} · {option} · the mission applies it at its next step", record.id), ok: true, ..Default::default() });
                }
                let text = self.overrule(&record.id, &option)?;
                let _ = talk::post_resolved(&store, &m, &option, &format!("You overruled {}: \"{option}\" instead of \"{}\". Rolled back to its checkpoint; Meccha redoes the work.", record.id, record.decision), true);
                Ok(UserPress { line: format!("Overruled {} · {option}", record.id), note: Some(text), redo: true, ok: true, ..Default::default() })
            }
            Some(Data::Ask { question }) => {
                let text = self.answer_from_user(&question.id, a)?;
                Ok(UserPress { line: format!("Answered {} · {}", question.id, self.answer_given(&question.id, a)), note: Some(text), ok: true, ..Default::default() })
            }
            _ => {
                let pressed = store.press(m.id, a, talk::YOU)?;
                Ok(UserPress { line: format!("Pressed {a} on m{}", pressed.id), ok: true, ..Default::default() })
            }
        }
    }
}
