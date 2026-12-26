//! The agent's side of practice (`crate::practice`): starting it, sending
//! its helpers out, and going on after a "done".

use super::{run_subagent_inner, spawn_background_subagent, Agent, AgentEvent};
use crate::practice::rounds::{self, Guard};
use crate::practice::{self, Next};
use crate::provider::{Block, Message};
use serde_json::json;
use tokio::sync::mpsc::UnboundedSender;

impl Agent {
    /// Work without a finish begins: say so once, and send somebody to find
    /// out how the best do it. Returns at once for everything else.
    pub(super) async fn practice_begins(&mut self, tx: &Option<UnboundedSender<AgentEvent>>) {
        let ctx = self.tool_context();
        let Some(opening) = practice::opening(&ctx, self.nobody_there()) else { return };
        self.listed_tools.insert(practice::TOOL.into());
        self.emit_tx(tx, AgentEvent::Notice("This can always be better: a helper finds out how the best do it, every try is measured, and the best one is kept.".into()));
        self.push_harness_message(tx, opening);
        let Some(call) = practice::study(&ctx) else { return };
        if let Ok(said) = spawn_background_subagent(&ctx, &call).await {
            if let Some(id) = said.rsplit_once("[agent_id: ").and_then(|(_, r)| r.split(']').next()) {
                practice::studying(&self.state, id);
            }
            // One at a time on this server: who finds out how goes first,
            // or it would only be heard when the work is over.
            if crate::swarm::pool().stats().capacity == 1 {
                self.await_background_reports(tx).await;
            }
        }
    }

    /// Nobody is there to say whether the work should go on.
    fn nobody_there(&self) -> bool {
        self.runtime.unattended || self.unattended_mission() || crate::presence::local() == crate::presence::Presence::Away
    }

    /// After a "done": rounds, for as long as they bring something and there
    /// is a reason for them. `answer` is the person's, and is replaced when
    /// a round made something better. True when the maker is asked for
    /// something and its turn goes on.
    pub(super) async fn practice_goes_on(&mut self, tx: &Option<UnboundedSender<AgentEvent>>, answer: &mut String) -> bool {
        loop {
            match practice::finish(&self.state, self.nobody_there()) {
                Next::Finish => return false,
                Next::Ask(text) => {
                    self.emit_tx(tx, AgentEvent::Notice("There is time to make it better: going on.".into()));
                    self.push_harness_message(tx, text);
                    return true;
                }
                Next::Round => match self.practice_round(tx, answer).await {
                    After::Next => {}
                    After::Over => return false,
                    After::Spoken => return true,
                }
            }
        }
    }

    /// The study of the field is for the rounds: the first whole version
    /// does not wait for it, and it does not go into this talk.
    pub(super) async fn practice_hears_study(&mut self) {
        let Some(id) = practice::study_for_rounds(&self.state, self.nobody_there()) else { return };
        let state = self.state.clone();
        let background = &state.background_agents;
        let wait = background.wait_until(|bg| !bg.is_running(&id));
        let heard = self.unless_steered(async {
            match &self.slot {
                Some(slot) => slot.lend(wait).await,
                None => wait.await,
            }
        });
        if heard.await.is_some() {
            for r in background.take_reports(&self.session_id, Some(std::slice::from_ref(&id))) {
                practice::report(&self.state, &r.id, &r.status, &r.text);
            }
        }
    }

    /// One round: a helper with a fresh talk, in a copy of the folder.
    async fn practice_round(&mut self, tx: &Option<UnboundedSender<AgentEvent>>, answer: &mut String) -> After {
        let ctx = self.tool_context();
        let guard = Guard::new(&ctx);
        let begun = {
            let ctx = ctx.clone();
            tokio::task::spawn_blocking(move || rounds::begin(&ctx)).await.unwrap_or_else(|e| Err(e.to_string()))
        };
        let ready = match begun {
            Ok(inside) => rounds::measures(&inside).await.map(|_| inside).map_err(|why| format!("the measurement does not run in a copy of the folder ({why})")),
            Err(why) => Err(format!("the folder could not be copied ({why})")),
        };
        let inside = match ready {
            Ok(inside) => inside,
            Err(why) => {
                rounds::wind_up(&ctx);
                guard.over();
                practice::end(&self.state);
                let said = format!("Not gone on by itself: {why}, and a try in the folder itself could leave it half done. What is there stands.");
                self.emit_tx(tx, AgentEvent::Notice(said.clone()));
                answer.push_str(&format!("\n\n[{said}]"));
                return After::Over;
            }
        };
        self.emit_tx(tx, AgentEvent::Notice("Going on from the best version with a fresh head, in a copy: your folder keeps what is good until something better is there.".into()));
        let Some(text) = practice::round(&self.state, answer, &crate::tools::running_tasks(&self.state), self.history_log().as_deref()) else { return After::Over };
        let mut call = json!({
            "subagent_type": "general-purpose", "description": "Make it better", "model": self.model,
            "prompt": format!("{}{}\n\n{text}", crate::compaction::user_requests(&self.messages).join("\n\n"), self.pictures_asked_with()),
        });
        if let Some(schema) = &self.output_schema {
            call["output_schema"] = schema.clone();
        }
        let left = practice::left(&self.state);
        let ran = {
            let run = run_subagent_inner(&inside, &call, None, None);
            let run = async {
                match left {
                    Some(left) => tokio::time::timeout(left, run).await.ok(),
                    None => Some(run.await),
                }
            };
            self.unless_steered(async {
                match &self.slot {
                    Some(slot) => slot.lend(run).await,
                    None => run.await,
                }
            }).await
        };
        let spoken = ran.is_none();
        let report = ran.flatten();
        let cut_off = report.is_none();
        if !cut_off {
            rounds::decide(&inside).await;
        }
        let at_home = practice::home_names(&self.state);
        let ended = {
            let ctx = ctx.clone();
            tokio::task::spawn_blocking(move || rounds::wind_up(&ctx)).await.ok().flatten()
        };
        guard.over();
        let Some(ended) = ended else { return After::Over };
        if ended.trouble.is_some() || spoken {
            practice::end(&self.state);
        }
        let said = ended.said(cut_off);
        if cut_off || ended.better.is_some() {
            self.emit_tx(tx, AgentEvent::Notice(said.clone()));
        }
        if ended.better.is_some() || cut_off {
            // The answer is the round's own; when it gave none, the one
            // there was, with what the program knows.
            let own = match report {
                Some(Ok((text, false))) if ended.trouble.is_none() => Some(at_home(text.rsplit_once("\n\n[agent_id: ").map_or(text.as_str(), |(t, _)| t))),
                _ => None,
            };
            match own.filter(|t| !crate::witness::stands(t)) {
                Some(text) => *answer = text,
                None if ended.better.is_some() && self.output_schema.is_none() => answer.push_str(&format!("\n\n[Gone on after this answer: {said}]")),
                None => {}
            }
            self.push_harness_message(tx, format!("{}\n{said}\nIt was made by a helper that knew the person's words, the files and the record. The person has the answer that follows.\n</open_work>", practice::OPEN));
            let message = Message::assistant_text(answer.clone());
            self.messages.push(message.clone());
            self.persist_message(&message);
            self.emit_tx(tx, AgentEvent::AssistantMessage(message));
        }
        if spoken { After::Spoken } else { After::Next }
    }

    /// The pictures that came with the person's words, as files to open.
    fn pictures_asked_with(&self) -> String {
        let mut files = Vec::new();
        for message in self.messages.iter().filter(|m| !crate::compaction::user_requests(std::slice::from_ref(m)).is_empty()) {
            for block in &message.content {
                let Block::Image { media_type, data, .. } = block else { continue };
                let file = self.session_dir.join("practice").join(format!("asked-{}.{}", files.len() + 1, media_type.rsplit('/').next().unwrap_or("png")));
                let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data).unwrap_or_default();
                if !bytes.is_empty() && file.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::write(&file, bytes).is_ok() {
                    files.push(file.display().to_string());
                }
            }
        }
        if files.is_empty() { String::new() } else { format!("\n\nWith these pictures: {}", files.join(", ")) }
    }

    /// A round that was cut off is told to the next turn.
    pub(super) fn practice_cut_off(&self, tx: &Option<UnboundedSender<AgentEvent>>) -> Option<Block> {
        let (said, news) = rounds::cut_off(&self.tool_context())?;
        if news {
            self.emit_tx(tx, AgentEvent::Notice(said.clone()));
        }
        Some(Block::Text { text: format!("{}\nBefore this message: {said}\n</open_work>", practice::OPEN) })
    }
}

/// What follows a round.
enum After {
    Next,
    Over,
    /// The person said something: they come first.
    Spoken,
}

#[cfg(test)]
mod tests {
    use crate::mock_server::{MockServer, Reply};
    use serde_json::json;

    /// A session about something that can always be better, with what the
    /// first look would have heard, and what the maker and its rounds say.
    async fn open_work(dir: &std::path::Path, best: bool, round: fn(&str, &str) -> Reply) -> (MockServer, super::Agent) {
        std::fs::write(dir.join("pile.txt"), "372\n").unwrap();
        let server = MockServer::start(vec![Reply::Text("nobody asked this".into())]).await;
        *server.router.lock().unwrap() = Some(Box::new(move |body| {
            let all = body["messages"].to_string();
            let last = body["messages"].as_array().unwrap().last().unwrap().to_string();
            Some(if all.contains("Report in this form, and nothing else") {
                Reply::Text("BEST KNOWN: 512, https://a.example\nWAY: 1. take products of small ones".into())
            } else if all.contains("there is time to make it better") {
                round(&all, &last)
            } else if last.contains("what now?") {
                Reply::Text("Heard.".into())
            } else if all.contains("Try 1:") {
                Reply::Text("Here are 372.".into())
            } else {
                Reply::Tool { name: "Score".into(), input: json!({"tried": "greedy", "command": "cat pile.txt"}) }
            })
        }));
        let agent = crate::agent::tests::mock_agent(dir, &server.url, 100_000);
        agent.permissions.set_mode(crate::config::PermissionMode::BypassPermissions);
        crate::practice::heard(&agent.tool_context(), &json!({"open": {"field": "Cap sets", "measure": "cards, higher is better", "minutes": 0, "best": best, "before": 0}}), "the largest pile of cards", "m");
        (server, agent)
    }

    fn pile(dir: &std::path::Path) -> String {
        std::fs::read_to_string(dir.join("pile.txt")).unwrap()
    }

    #[tokio::test]
    async fn rounds_make_it_better_in_a_copy_and_the_folder_gets_what_is_better() {
        let dir = tempfile::tempdir().unwrap();
        let (server, mut agent) = open_work(dir.path(), true, |all, last| {
            // A fresh head: the person's words and the record.
            assert!(all.contains("the largest pile of cards") && all.contains("take products of small ones") && all.contains("greedy"), "{all}");
            if all.contains("products (own)") {
                Reply::Text("OK".into())
            } else if last.contains("Try 2:") {
                Reply::Text("Here are 448.".into())
            } else if last.contains("\"tool_result\"") {
                Reply::Tool { name: "Score".into(), input: json!({"tried": "products", "from": "own"}) }
            } else {
                Reply::Tool { name: "Bash".into(), input: json!({"command": "echo 448 > pile.txt"}) }
            }
        }).await;
        let done = agent.run_turn("the largest pile of cards", &None).await;
        assert_eq!((done.result.as_str(), pile(dir.path()).as_str()), ("Here are 448.", "448\n"));
        let records = crate::practice::all(&crate::practice::root(&agent.runtime.config_dir));
        assert_eq!(records[0].jobs[0].tries.iter().map(|t| t.score).collect::<Vec<_>>(), [Some(372.0), Some(448.0)]);
        assert!(records[0].way.starts_with("BEST KNOWN: 512"));
        // The talk goes on from the answer the person has.
        assert_eq!(agent.messages.last().unwrap().text(), "Here are 448.");
        let bodies = server.bodies.lock().unwrap();
        assert!(!bodies.iter().any(|b| b.to_string().contains("nobody asked this")));
    }

    #[tokio::test]
    async fn a_person_who_is_there_and_asked_for_no_more_gets_the_first_whole_version() {
        let dir = tempfile::tempdir().unwrap();
        let (server, mut agent) = open_work(dir.path(), false, |_, _| panic!("no round was asked for")).await;
        assert_eq!(agent.run_turn("the largest pile of cards", &None).await.result, "Here are 372.");
        drop(server);
    }

    #[tokio::test]
    async fn stopped_in_the_middle_the_folder_holds_the_last_good_version() {
        let dir = tempfile::tempdir().unwrap();
        let (server, mut agent) = open_work(dir.path(), true, |_, _| Reply::Tool { name: "Bash".into(), input: json!({"command": "echo half > pile.txt; sleep 60"}) }).await;
        let half = || walk(&agent_dir(dir.path()), "pile.txt").iter().any(|p| std::fs::read_to_string(p).is_ok_and(|t| t == "half\n"));
        tokio::select! {
            done = agent.run_turn("the largest pile of cards", &None) => panic!("{}", done.result),
            _ = async { while !half() { tokio::time::sleep(std::time::Duration::from_millis(50)).await } } => {}
            _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => panic!("no round was seen at work"),
        }
        assert_eq!(pile(dir.path()), "372\n");
        let next = tokio::time::timeout(std::time::Duration::from_secs(30), agent.run_turn("what now?", &None)).await;
        assert_eq!(next.expect("their next message begins no round").result, "Heard.");
        let bodies = server.bodies.lock().unwrap();
        assert!(bodies.iter().any(|b| b.to_string().contains("Before this message: Round 1 was cut off. The folder holds try 1 (greedy), 372, as before. Under way was a change to pile.txt")), "{:?}", bodies.last());
    }

    /// Where a folder without git has its copies.
    fn agent_dir(dir: &std::path::Path) -> std::path::PathBuf {
        dir.join(".meccha-test/session/attempts")
    }

    fn walk(dir: &std::path::Path, name: &str) -> Vec<std::path::PathBuf> {
        ignore::WalkBuilder::new(dir).standard_filters(false).build().flatten().map(|e| e.into_path()).filter(|p| p.ends_with(name)).collect()
    }

    #[tokio::test]
    async fn ordinary_work_costs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![Reply::Text("Paris.".into())]).await;
        let mut agent = crate::agent::tests::mock_agent(dir.path(), &server.url, 100_000);
        crate::practice::heard(&agent.tool_context(), &json!({"methods": [], "open": null}), "capital of France?", "m");
        assert_eq!(agent.run_turn("capital of France?", &None).await.result, "Paris.");
        assert_eq!(server.bodies.lock().unwrap().len(), 1);
    }
}
