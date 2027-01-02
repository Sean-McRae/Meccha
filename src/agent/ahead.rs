//! Calls that run while their reply is still being written. A call is the
//! model's own finished decision the moment its arguments are whole: nothing
//! it writes afterwards changes it, so nothing is won by letting it wait for
//! the end of the reply.
//!
//! Each goes the way of every call (hooks, permissions, scope, results, the
//! log): [`Agent::run_calls`], on a copy of the agent's handles ([`Hands`]),
//! so that the loop itself stays free to finish the reply. Looking goes on
//! side by side, everything else one after the other. What has to be asked
//! of the person waits until the reply is there to be read, and what happens
//! is shown under the message it belongs to.
//!
//! A list of steps ([`crate::tools::computer`]) begins with its first whole
//! step, when it may act without a question: each further one is handed on
//! as soon as it is written. When it ends before the list does (a step
//! failed, something came up that the model has not seen), what the model
//! still writes is about a state that is gone: the reply is cut off there,
//! and the model is shown what is new.
//!
//! What has begun is kept, whatever becomes of the reply: a broken line, an
//! interrupt and a killed program leave the calls and their results behind,
//! and none is made a second time.

use super::*;
use crate::tools::computer::{as_act, takes_steps};
use crate::tools::Steps;
use crate::provider::STAY;
use meccha_desk::hands::{as_written, Next};
use futures_util::stream::FuturesUnordered;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::watch;


/// What is passed on of the calls of a reply that is still coming in. Every
/// one comes with all before it: after the first that waits for the end none
/// can begin any more, and thousands of them would be kept for nothing.
#[derive(Default)]
pub(super) struct PassedOn(std::sync::atomic::AtomicBool);

impl PassedOn {
    pub fn wants(&self, so_far: &[Block]) -> bool {
        let waits = matches!(so_far.last(), Some(Block::ToolUse { name, .. }) if STAY.contains(&name.as_str()));
        !if waits { self.0.swap(true, Ordering::Relaxed) } else { self.0.load(Ordering::Relaxed) }
    }
}

/// What an agent that only runs calls ahead has besides the agent's own.
pub(super) struct Hands {
    /// The session's log.
    pub log: Option<PathBuf>,
    /// The reply is there and shown.
    over: watch::Receiver<bool>,
    /// Straight to whoever shows it.
    pub tx: Option<UnboundedSender<AgentEvent>>,
    /// For the call that is about to run: what follows of it, and at its end
    /// the input it had by then.
    steps: std::sync::Mutex<Option<Steps>>,
    written: std::sync::Mutex<Option<Value>>,
    /// The conversation since the person said yes to something held: a call
    /// has to know whether the agent has looked again.
    pub since_yes: Vec<Message>,
}

impl Hands {
    pub fn steps(&self) -> Option<Steps> {
        self.steps.lock().unwrap().take()
    }

    pub async fn reply_is_shown(&self) {
        // An end without one ends this too.
        let _ = self.over.clone().wait_for(|over| *over).await;
        // What went before goes on the screen before the question.
        tokio::task::yield_now().await;
    }
}

/// How a run of calls ended.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum End {
    /// Every one has its result.
    On,
    /// One went on in the background (`wrote`: for a message of the
    /// person's); those after it were not begun.
    Moved { wrote: bool },
    /// The person stopped the turn at a question.
    Stopped,
}

/// What ran ahead.
pub(super) struct Done {
    /// The last call ended before it was written to its end.
    pub cut: bool,
    pub ran: Vec<String>,
    pub results: Vec<Block>,
    pub end: End,
}

pub(super) struct Ahead {
    work: BoxFuture<'static, Done>,
    done: Option<Done>,
    /// What happened, until the reply is shown.
    events: UnboundedReceiver<AgentEvent>,
    over: watch::Sender<bool>,
    tx: Option<UnboundedSender<AgentEvent>>,
}

impl Ahead {
    /// Do what there is to do; ends only when the rest of the reply has
    /// become pointless.
    pub async fn work(&mut self) {
        if self.done.is_none() {
            self.done = Some((&mut self.work).await);
        }
        if !self.done.as_ref().is_some_and(|done| done.cut) {
            std::future::pending::<()>().await;
        }
    }

    /// The rest of the reply is not wanted any more: what runs comes to its
    /// end, and nothing else begins.
    pub async fn settle(&mut self) {
        if self.done.is_none() {
            self.done = Some((&mut self.work).await);
        }
    }

    fn show(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            event_tx(&self.tx, event);
        }
    }

    /// The reply is shown: what ran under it, and the end of what still runs.
    pub async fn finish(mut self) -> Done {
        self.show();
        self.over.send_replace(true);
        let done = match self.done.take() {
            Some(done) => done,
            None => loop {
                tokio::select! {
                    biased;
                    Some(event) = self.events.recv() => event_tx(&self.tx, event),
                    done = &mut self.work => break done,
                }
            },
        };
        self.show();
        // A command left in the background may still have something to show.
        let (_, nothing) = unbounded_channel();
        let mut events = std::mem::replace(&mut self.events, nothing);
        if let Some(tx) = self.tx.take() {
            tokio::spawn(async move {
                while let Some(event) = events.recv().await {
                    if tx.send(event).is_err() {
                        break;
                    }
                }
            });
        }
        done
    }
}

impl Drop for Ahead {
    /// The reply never came to its end: what was done is shown all the same.
    fn drop(&mut self) {
        self.show();
    }
}

/// What makes a call the one it is meant to be: a name slightly off, two
/// kinds of edit mixed up, a call through ToolSearch, numbers sent as text.
pub(super) struct Mending {
    shape: crate::models::profile::CallShape,
    offered: Vec<String>,
    usable: Vec<ToolDef>,
    state: Arc<AppState>,
}

impl Mending {
    /// Put `block` right and say what was wrong with it.
    pub fn mend(&self, block: &mut Block) -> Vec<String> {
        let mut repairs = Vec::new();
        let usable_names: Vec<&str> = self.usable.iter().map(|t| t.name.as_str()).collect();
        if let Block::ToolUse { name, input, .. } = block {
            // The exact name of a tool that waits for ToolSearch is that
            // tool, whatever else goes by the name elsewhere.
            if self.shape.repair && !usable_names.contains(&name.as_str()) {
                let available: Vec<&str> = self.offered.iter().map(String::as_str).collect();
                if let Some(fixed) = crate::models::repair::repair_name(name, &available, &self.shape.aliases) {
                    *name = fixed;
                    repairs.push("name".to_string());
                }
            }
            // Several edits at once under the name of the single one: what is
            // meant is plain.
            if name == "Edit" && input["edits"].is_array() && input.get("old_string").is_none() {
                *name = "MultiEdit".to_string();
            }
            // And the other way round.
            if name == "MultiEdit" && input.get("edits").is_none() && input["old_string"].is_string() {
                *name = "Edit".to_string();
            }
            if let Some(kinds) = crate::models::repair::take_marker(input) {
                repairs.extend(kinds.split(',').map(str::to_string));
            }
        }
        // A loaded tool called through ToolSearch is that tool's call, if
        // this agent may use it at all.
        let unwrapped = loaded_tools::unwrap(block, |name| {
            let fixed = self.shape.repair.then(|| crate::models::repair::repair_name(name, &usable_names, &self.shape.aliases)).flatten();
            fixed.or_else(|| usable_names.contains(&name).then(|| name.to_string()))
        });
        self.state.loaded_tools.lock().unwrap().extend(unwrapped);
        if let Block::ToolUse { name, input, .. } = block {
            if let Some(def) = self.usable.iter().find(|t| &t.name == name) {
                // One that came later was called straight: it goes back to
                // the server the way the list it was sent allows.
                if crate::mcp::McpManager::is_mcp_tool(name) && !self.offered.contains(name) {
                    self.state.loaded_tools.lock().unwrap().insert(name.clone());
                }
                crate::tools::coerce_to_schema(input, &def.input_schema);
            }
        }
        repairs
    }
}

/// The call whose steps are done while it is written.
struct Writing {
    id: String,
    to: std::sync::mpsc::Sender<Next>,
    /// How many steps it has been given.
    given: usize,
}

fn call_of(reply: &[Block]) -> Option<(&String, &String, &Value)> {
    match reply.last() {
        Some(Block::ToolUse { id, name, input }) => Some((id, name, input)),
        _ => None,
    }
}

impl Agent {
    /// How this agent's calls are put right; `offered` are the tools of the
    /// request.
    pub(super) fn mending(&self, offered: &[String]) -> Mending {
        let loaded: Vec<String> = self.state.loaded_tools.lock().unwrap().iter().cloned().collect();
        Mending {
            shape: self.runtime.provider.profile(&self.model).profile.calls.clone(),
            offered: offered.iter().cloned().chain(loaded).collect(),
            usable: self.definitions(false),
            state: self.state.clone(),
        }
    }

    /// Characters the results of the next batch may add, which is nobody's
    /// question while there is only one.
    pub(super) fn room_for_results(&self) -> usize {
        (self.window().max(8_000) * 4 / 5).saturating_sub(self.estimate_request_tokens()) * 3
    }

    /// Be ready to run the calls of the next reply as they come in.
    pub(super) fn begin_ahead(&self, tx: &Option<UnboundedSender<AgentEvent>>, offered: Vec<String>, calls: UnboundedReceiver<Delta>) -> Ahead {
        self.finished_results.lock().unwrap().clear();
        self.begun.lock().unwrap().clear();
        self.shown.store(false, Ordering::SeqCst);
        self.room.store(usize::MAX, Ordering::SeqCst);
        let (held, events) = unbounded_channel();
        let (over, shown) = watch::channel(false);
        let held = tx.is_some().then_some(held);
        let log = self.history_log().filter(|_| self.unsaved.is_none());
        let since_yes = if self.supervised() { crate::daemon::held::again::since_a_yes(&self.messages) } else { Vec::new() };
        let hands = self.hands(held.clone(), Some(Hands { log, over: shown, tx: tx.clone(), steps: Default::default(), written: Default::default(), since_yes }));
        let work: BoxFuture<'static, Done> = Box::pin(async move { hands.run_ahead(&held, &offered, calls).await });
        Ahead { work, done: None, events, over, tx: tx.clone() }
    }

    /// This agent's handles, without its conversation.
    pub(super) fn hands(&self, event_tx: Option<UnboundedSender<AgentEvent>>, hands: Option<Hands>) -> Agent {
        Agent {
            runtime: self.runtime.clone(),
            state: self.state.clone(),
            permissions: self.permissions.clone(),
            session: None,
            open: None,
            session_id: self.session_id.clone(),
            session_dir: self.session_dir.clone(),
            messages: Vec::new(),
            live: Default::default(),
            asked_at: self.asked_at,
            listed_tools: self.listed_tools.clone(),
            late_listed: self.late_listed.clone(),
            knows_since: self.knows_since,
            prompter: self.prompter.clone(),
            interactive: self.interactive,
            depth: self.depth,
            max_turns: self.max_turns,
            system_prompt: String::new(),
            model: self.model.clone(),
            allowed_tools: self.allowed_tools.clone(),
            disallowed_tools: self.disallowed_tools.clone(),
            at_hand: self.at_hand.clone(),
            output_schema: None,
            agent_label: self.agent_label.clone(),
            slot: self.slot.clone(),
            their_words: false,
            colleagues: Vec::new(),
            takes_colleagues: false,
            colleague_look: Default::default(),
            looked_at: 0,
            directed: None,
            stood: 0,
            sent_init: true,
            event_tx,
            prompt_states: Vec::new(),
            unsaved: None,
            polish_original: None,
            took_prompt: false,
            typed: None,
            readings: self.readings.clone(),
            finished_results: self.finished_results.clone(),
            begun: self.begun.clone(),
            hands,
            room: self.room.clone(),
            shown: self.shown.clone(),
            outputs_go_soon: false,
            summed_ahead: None,
            carried: 0.0,
            put_away: Default::default(),
            wanted_again: 1.0,
            streamed_reply: self.streamed_reply.clone(),
            last_word: None,
            moments: self.moments.clone(),
            state_notice: None,
            agent_tool_note: self.agent_tool_note.clone(),
            opening: None,
        }
    }

    async fn run_ahead(self, tx: &Option<UnboundedSender<AgentEvent>>, offered: &[String], mut calls: UnboundedReceiver<Delta>) -> Done {
        let agent = &self;
        // A hook may make a call that looks into one that changes something.
        let hooked = agent.runtime.hooks.has("PreToolUse");
        let mut mending: Option<Mending> = None;
        // With whether it is whole.
        let mut waiting: std::collections::VecDeque<(Vec<Block>, bool)> = Default::default();
        let mut writing: Option<Writing> = None;
        // Its steps would have to be asked for: that is done for all at once.
        let mut asks = String::new();
        let mut running = FuturesUnordered::new();
        let mut begun: Vec<Block> = Vec::new();
        let mut results: BTreeMap<usize, Vec<Block>> = BTreeMap::new();
        let (mut open, mut alone, mut end, mut cut) = (true, false, End::On, false);
        loop {
            while let Some((so_far, whole)) = waiting.front() {
                let whole = *whole;
                let at = begun.len();
                let before = so_far.iter().filter(|b| matches!(b, Block::ToolUse { .. })).count().saturating_sub(1);
                let Some(Block::ToolUse { id, name, input }) = so_far.last() else { break };
                let looks = whole && !hooked && only_reads(name, input, &agent.runtime.cwd) && !waits_first(name, input);
                // One before it could not be begun, so neither can this. A
                // message of the person's is told once, for all that wait.
                let waits = !looks && agent.message_waits();
                if end != End::On || before != at || waits || STAY.contains(&name.as_str()) {
                    waiting.clear();
                    calls.close();
                    open = false;
                    break;
                }
                if !running.is_empty() && (alone || !looks) {
                    break;
                }
                if !whole {
                    if !open || asks == *id || !agent.may_begin(name, input) {
                        asks = id.clone();
                        break;
                    }
                    let (to, more) = std::sync::mpsc::channel();
                    writing = Some(Writing { id: id.clone(), to, given: as_written(input).len() });
                    if let Some(hands) = &agent.hands {
                        *hands.steps.lock().unwrap() = Some(Arc::new(std::sync::Mutex::new(Some(more))));
                    }
                }
                let call = [(id.clone(), name.clone(), input.clone())];
                begun.extend(so_far.last().cloned());
                let mut reply = so_far.clone();
                for (block, own) in reply.iter_mut().filter(|b| matches!(b, Block::ToolUse { .. })).zip(&begun) {
                    *block = own.clone();
                }
                waiting.pop_front();
                agent.note_begun(reply);
                alone = !looks;
                running.push(async move { (at, agent.run_calls(tx, &call, true).await) });
            }
            if running.is_empty() && !open {
                break;
            }
            tokio::select! {
                biased;
                Some((at, (blocks, ended))) = running.next(), if !running.is_empty() => {
                    results.insert(at, blocks);
                    if end == End::On {
                        end = ended;
                    }
                    // Nobody takes the rest of it.
                    if writing.take().is_some() {
                        waiting.clear();
                        calls.close();
                        (open, cut) = (false, true);
                    }
                }
                so_far = calls.recv(), if open => match so_far {
                    Some(delta) => {
                        let whole = matches!(delta, Delta::Call(_));
                        let (Delta::Call(mut so_far) | Delta::Writing(mut so_far)) = delta else { continue };
                        if let Some(block) = so_far.last_mut() {
                            mending.get_or_insert_with(|| agent.mending(offered)).mend(block);
                        }
                        let Some((id, ..)) = call_of(&so_far) else { continue };
                        if writing.as_ref().is_some_and(|w| w.id == *id) {
                            agent.hand_on(&mut writing, so_far, whole, &mut begun).await;
                        } else if let Some(same) = waiting.back_mut().filter(|(b, _)| call_of(b).is_some_and(|(known, ..)| known == id)) {
                            *same = (so_far, whole);
                        } else {
                            waiting.push_back((so_far, whole));
                        }
                    }
                    // A call that never became whole ends with what it has.
                    None => (open, writing) = (false, None),
                },
            }
        }
        let ran = begun.iter().filter_map(|b| if let Block::ToolUse { id, .. } = b { Some(id.clone()) } else { None }).collect();
        Done { cut, ran, results: results.into_values().flatten().collect(), end }
    }

    /// Whether a call may begin with its first steps: nothing about it has to
    /// be asked, and nobody wants to see it whole before.
    fn may_begin(&self, name: &str, input: &Value) -> bool {
        let hooks = &self.runtime.hooks;
        if !takes_steps(name) || hooks.has("PreToolUse") {
            return false;
        }
        let Some(act) = as_act(input) else { return false };
        matches!(self.permissions.check(name, &crate::tools::browser::placed(&self.session_id, name, &act)), Decision::Allow)
    }

    /// Give the call that runs the steps that were written since.
    async fn hand_on(&self, writing: &mut Option<Writing>, mut reply: Vec<Block>, whole: bool, begun: &mut [Block]) {
        let (Some(to), Some(last)) = (writing.as_mut(), begun.last_mut()) else { return };
        let Some((name, input)) = call_of(&reply).map(|(_, name, input)| (name.clone(), input.clone())) else { return };
        *last = Block::ToolUse { id: to.id.clone(), name: name.clone(), input: input.clone() };
        for (block, own) in reply.iter_mut().filter(|b| matches!(b, Block::ToolUse { .. })).zip(begun.iter()) {
            *block = own.clone();
        }
        self.note_begun(reply);
        if let Some(hands) = &self.hands {
            *hands.written.lock().unwrap() = Some(input.clone());
        }
        let steps = as_written(&input);
        crate::pace::mark("steps given");
        for step in steps.iter().skip(to.given) {
            to.given += 1;
            let one = json!({"action": "batch", "steps": [step]});
            let next = match crate::scope::gate(&self.tool_context(), &name, &one).await {
                Some(refused) => Next::Not(refused),
                None => Next::Step(step.clone()),
            };
            let _ = to.to.send(next);
        }
        if whole {
            let _ = to.to.send(Next::Whole(input));
            *writing = None;
        }
    }

    /// The call as it was in the end, when it ran while it was written.
    pub(super) fn as_written(&self, call: &PreparedCall) -> Option<PreparedCall> {
        let input = self.hands.as_ref()?.written.lock().unwrap().take()?;
        Some(PreparedCall { input, ..call.clone() })
    }

    /// Before a call of an unfinished reply runs, it is known what was
    /// called: in here for an interrupt, in the log for a kill. Once the
    /// reply is whole both have it as it is.
    fn note_begun(&self, reply: Vec<Block>) {
        if self.hands.as_ref().is_some_and(|hands| *hands.over.borrow()) {
            return;
        }
        if let Some(path) = self.history_log() {
            let _ = crate::sessions::append_log_record(&path, &crate::sessions::SessionRecord::Begun { blocks: reply.clone() });
        }
        *self.begun.lock().unwrap() = reply;
    }

    /// The reply will not come to its end. The calls of it that ran stay in
    /// the conversation with their results; `reason` is that of the others.
    /// `ahead` ends here, with whatever of it still runs.
    pub(super) fn keep_begun(&mut self, tx: &Option<UnboundedSender<AgentEvent>>, ahead: Option<Ahead>, reason: &str) -> bool {
        let begun = std::mem::take(&mut *self.begun.lock().unwrap());
        if begun.is_empty() {
            return false;
        }
        let message = Message::assistant_blocks(begun);
        self.messages.push(message.clone());
        self.persist_message(&message);
        self.emit_tx(tx, AgentEvent::AssistantMessage(message));
        // With all of them done their results are there as they are.
        let results = ahead.and_then(|mut ahead| ahead.done.take()).map(|done| done.results).unwrap_or_default();
        if results.is_empty() {
            self.repair_dangling_tool_uses(reason);
        } else {
            self.finished_results.lock().unwrap().clear();
            let message = Message::user_blocks(results);
            self.messages.push(message.clone());
            self.persist_message(&message);
            self.emit_tx(tx, AgentEvent::UserMessage(message));
        }
        self.streamed_reply.lock().unwrap().clear();
        true
    }
}
