//! The agent's side of practice (`crate::practice`): starting it, sending
//! its helpers out, and going on after a "done".

use super::{spawn_background_subagent, Agent, AgentEvent};
use crate::practice::{self, Next};
use tokio::sync::mpsc::UnboundedSender;

impl Agent {
    /// Work without a finish begins: say so once, and send somebody to find
    /// out how the best do it. Returns at once for everything else.
    pub(super) async fn practice_begins(&mut self, tx: &Option<UnboundedSender<AgentEvent>>) {
        let ctx = self.tool_context();
        let Some(opening) = practice::opening(&ctx) else { return };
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

    /// Whether the work goes on after it was called done.
    pub(super) async fn practice_goes_on(&mut self, tx: &Option<UnboundedSender<AgentEvent>>) -> bool {
        let text = match practice::finish(&self.state) {
            Next::Finish => return false,
            Next::Again(text) => text,
            Next::Stuck => {
                let ctx = self.tool_context();
                self.emit_tx(tx, AgentEvent::Notice("Nothing better came last time: somebody who was not there looks for another way.".into()));
                let report = match practice::outsider(&ctx) {
                    Some(call) => super::run_subagent_boxed(&ctx, &call).await.unwrap_or_default(),
                    None => String::new(),
                };
                match practice::unstuck(&self.state, &report) {
                    Some(text) => text,
                    None => return false,
                }
            }
        };
        self.emit_tx(tx, AgentEvent::Notice("There is time to make it better: going on.".into()));
        self.push_harness_message(tx, text);
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::mock_server::{MockServer, Reply};
    use serde_json::json;

    /// A session about something that can always be better, with what the
    /// first look would have heard.
    fn open_work(agent: &super::Agent) {
        let ctx = agent.tool_context();
        crate::practice::heard(&ctx, &json!({"open": {"field": "Cap sets", "measure": "cards, higher is better", "minutes": 0, "before": 0}}), "the largest pile of cards", "m");
    }

    #[tokio::test]
    async fn work_without_a_finish_is_studied_measured_and_goes_on_until_nothing_better_comes() {
        let dir = tempfile::tempdir().unwrap();
        let score = |n: u32| Reply::Tool { name: "Score".into(), input: json!({"tried": format!("way {n}"), "from": "own", "command": format!("echo {n}"), "best_known": 512, "best_known_from": "https://a.example"}) };
        let server = MockServer::start(vec![Reply::Text("nobody asked this".into())]).await;
        let answer = move |body: &serde_json::Value| {
            let all = body["messages"].to_string();
            let last = body["messages"].as_array().unwrap().last().unwrap().to_string();
            if all.contains("Report in this form, and nothing else") {
                return Reply::Text("BEST KNOWN: 512, https://a.example\nWAY: 1. take products of small ones".into());
            }
            if all.contains("is stuck:") {
                return Reply::Text("All tries are searches. Take the product.".into());
            }
            if last.contains("Take the product.") {
                return Reply::Text("OK".into());
            }
            if last.contains("there is time to make it better") {
                return if all.contains("way 448") { Reply::Text("OK".into()) } else { score(448) };
            }
            if last.contains("Try 1:") {
                return Reply::Text("Here are 372.".into());
            }
            if last.contains("Try 2:") {
                return Reply::Text("Here are 448.".into());
            }
            score(372)
        };
        *server.router.lock().unwrap() = Some(Box::new(move |body| Some(answer(body))));
        let mut agent = crate::agent::tests::mock_agent(dir.path(), &server.url, 100_000);
        open_work(&agent);
        let done = agent.run_turn("the largest pile of cards", &None).await;
        assert_eq!(done.result, "Here are 448.");
        // Its own tries rose, and still the known way was asked for first.
        assert!(agent.messages.iter().any(|m| m.text().contains("do that first, as its source says")));
        let records = crate::practice::all(&crate::practice::root(&agent.runtime.config_dir));
        let job = &records[0].jobs[0];
        assert_eq!(job.tries.iter().map(|t| t.score).collect::<Vec<_>>(), [Some(372.0), Some(448.0)]);
        assert!(records[0].way.starts_with("BEST KNOWN: 512") && job.known.as_ref().unwrap().0 == 512.0);

        // The next session starts from it.
        open_work(&agent);
        let said = crate::practice::opening(&agent.tool_context()).unwrap();
        assert!(said.contains("take products of small ones") && said.contains("way 448 (own): 372 → 448"), "{said}");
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
