//! Parts made side by side, judged by somebody else, and kept over a crash.

use super::tests::mock_agent;
use super::*;
use crate::mock_server::{MockServer, Reply};
use serde_json::json;

fn tool(name: &str, input: Value) -> Option<Reply> {
    Some(Reply::Tool { name: name.into(), input })
}

fn verdict(nearer: &str, good: bool, faults: &[&str]) -> Option<Reply> {
    Some(Reply::Text(json!({"nearer": nearer, "good": good, "faults": faults}).to_string()))
}

/// Who asks, by what stands in the talk; the number of tool results in it.
fn route(body: &Value) -> Option<Reply> {
    let text = body["messages"].to_string();
    let done = text.matches("\"tool_result\"").count();
    let write = |file: &str, content: &str| tool("Write", json!({"file_path": file, "content": content}));
    if text.contains("Judge one part") {
        return match (text.contains("The part: north"), text.contains("The version before it is in")) {
            (true, false) => verdict("first", false, &["the roof is flat, the target's is steep"]),
            (true, true) => verdict("before", false, &["the door is gone"]),
            _ => verdict("first", true, &[]),
        };
    }
    if text.contains("You make one part") {
        let north = text.contains("Your part: north");
        return match (north, text.contains("the roof is flat"), done) {
            (true, false, 0) => write("parts/north/house.txt", "north, version 1"),
            (true, true, 1) => tool("Bash", json!({"command": "echo 'north, version 2' > parts/north/house.txt"})),
            (false, _, 0) => write("parts/south/house.txt", "south, version 1"),
            _ => Some(Reply::Text("My house stands.".into())),
        };
    }
    match done {
        0 => tool("Parts", json!({"whole": "A street of two houses, 10 m wide each.", "parts": [
            {"name": "north", "make": "the north house", "against": "north.jpg"},
            {"name": "south", "make": "the south house", "against": "south.jpg"}
        ]})),
        // First versions and verdicts come one by one.
        n if n < 12 && !(text.contains("which is back in place") && (text.contains("judged good") || text.contains("In already:"))) => tool("AgentWait", json!({})),
        _ => Some(Reply::Text("The street is there.".into())),
    }
}

#[tokio::test]
async fn parts_are_made_and_judged_by_others_and_a_worse_version_is_taken_back() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("ok".into())]).await;
    *server.router.lock().unwrap() = Some(Box::new(route));
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    let result = agent.run_turn("Build me a street with two houses.", &None).await;
    assert_eq!(result.result, "The street is there.");
    let read = |p: &str| std::fs::read_to_string(dir.path().join(p)).unwrap();
    assert_eq!((read("parts/north/house.txt").as_str(), read("parts/south/house.txt").as_str()), ("north, version 1", "south, version 1"));
    let plan: Value = serde_json::from_str(&read(".meccha-test/session/parts.json")).unwrap();
    assert_eq!((&plan["parts"][0]["state"], &plan["parts"][0]["judged"], &plan["parts"][1]["state"], &plan["parts"][1]["judged"]), (&json!("in"), &json!(2), &json!("in"), &json!(1)));
    let bodies = server.bodies.lock().unwrap();
    let of = |words: &str| bodies.iter().filter(|b| b["messages"].to_string().contains(words)).collect::<Vec<_>>();
    // The makers know what the person said, and the lead what is still off.
    assert!(of("You make one part").iter().all(|b| b["messages"].to_string().contains("Build me a street with two houses.")));
    let first = of("Its first version can be used now").into_iter().next().expect("told before it is judged");
    assert!(!first["messages"].to_string().contains("which is back in place"));
    let lead = bodies.last().unwrap()["messages"].to_string();
    assert!(lead.contains("which is back in place") && lead.contains("the roof is flat") && lead.contains("judged good"), "{lead}");
}

/// Cut off while the north house is being made: the next turn goes on with
/// that one from its own talk, and the south house is not made again.
#[tokio::test]
async fn a_part_that_was_cut_off_goes_on_and_nothing_is_made_twice() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![Reply::Text("ok".into())]).await;
    *server.router.lock().unwrap() = Some(Box::new(|body: &Value| {
        let text = body["messages"].to_string();
        let north = text.contains("You make one part") && text.contains("Your part: north") && text.contains("tool_result");
        if north && !text.contains("cut off in the middle") {
            return Some(Reply::Paced { open: None, pieces: vec![] });
        }
        route(body)
    }));
    {
        let mut agent = mock_agent(dir.path(), &server.url, 100_000);
        let cut = tokio::time::timeout(std::time::Duration::from_secs(15), agent.run_turn("Build me a street with two houses.", &None)).await;
        assert!(cut.is_err(), "the north house never ends");
        agent.state.background_agents.stop_children("mock-session");
    }
    let state = || serde_json::from_str::<Value>(&std::fs::read_to_string(dir.path().join(".meccha-test/session/parts.json")).unwrap()).unwrap();
    assert_eq!((&state()["parts"][0]["state"], &state()["parts"][1]["state"]), (&json!("making"), &json!("in")));
    let before = server.bodies.lock().unwrap().len();
    let mut agent = mock_agent(dir.path(), &server.url, 100_000);
    let result = agent.run_turn("Go on.", &None).await;
    assert!(!result.is_error, "{}", result.result);
    let bodies = server.bodies.lock().unwrap();
    let after: Vec<String> = bodies[before..].iter().map(|b| b["messages"].to_string()).collect();
    assert!(after.iter().any(|t| t.contains("Your part: north") && t.contains("cut off in the middle") && t.contains("north, version 1")), "it goes on from its own talk");
    assert!(!after.iter().any(|t| t.contains("Your part: south")), "the south house was in");
    assert_eq!(state()["parts"][0]["state"], json!("in"));
}
