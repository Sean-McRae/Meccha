use super::*;
use crate::harness::Mission;
use crate::tools::ToolContext;
use serde_json::{json, Value};
use std::cell::Cell;

thread_local! {
    /// Stands for `MECCHA_BRAIN=flat` in one test's thread.
    pub static FLAT: Cell<bool> = const { Cell::new(false) };
}

fn new(dir: &Path) -> PathBuf {
    begin(&root(dir), "Bridge  loads", "How much the old bridge carries", "main", dir).unwrap()
}

/// Entries by text, state; then links by id.
fn filled(dir: &Path, entries: &[(&str, &str)], links: &[(&str, &str, &str)]) -> PathBuf {
    let path = new(dir);
    change(&path, "main", |draft| {
        for (text, state) in entries {
            draft.put(Entry { text: text.to_string(), kind: "idea".into(), state: state.to_string(), ..Default::default() });
        }
        for (from, how, to) in links {
            assert!(draft.link(from, how, to, "", false), "{from} {how} {to}");
        }
        Ok(())
    })
    .unwrap();
    path
}

fn stand(path: &Path, id: &str, state: &str) -> Moved {
    change(path, "main", |draft| {
        let i = draft.brain.at(id).unwrap();
        let entry = Entry { state: state.into(), ..draft.brain.entries[i].clone() };
        draft.put(entry);
        Ok(())
    })
    .unwrap()
    .1
}

fn doubtful(path: &Path) -> Vec<String> {
    let brain = load(path).unwrap();
    brain.live().filter(|i| brain.doubt[*i].is_some()).map(|i| brain.entries[i].id.clone()).collect()
}

fn ids(of: &[(String, String)]) -> Vec<&str> {
    of.iter().map(|(id, _)| id.as_str()).collect()
}

fn use_brain(ctx: &ToolContext, mut input: Value) -> String {
    input["action"] = json!("brain");
    let out = crate::memory::tool::memory_tool(ctx, &input);
    assert!(!out.is_error, "{}", out.output);
    out.output
}

fn refused(ctx: &ToolContext, mut input: Value) -> String {
    input["action"] = json!("brain");
    let out = crate::memory::tool::memory_tool(ctx, &input);
    assert!(out.is_error, "{}", out.output);
    out.output
}

fn context(dir: &Path) -> ToolContext {
    let ctx = crate::tools::tests::test_context(dir);
    std::fs::create_dir_all(&ctx.session_dir).unwrap();
    ctx
}

#[test]
fn a_brain_is_read_back_as_it_was_written_and_a_torn_line_costs_only_itself() {
    let dir = tempfile::tempdir().unwrap();
    let path = filled(dir.path(), &[("The arch carries", "open"), ("The deck is rotten", "holds")], &[("E1", "depends on", "E2")]);
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("{\"at\":\"2026-12-3");
    std::fs::write(&path, text).unwrap();
    change(&path, "you", |draft| Ok(draft.put(Entry { text: "Measured at noon".into(), ..Default::default() }))).unwrap();
    let brain = load(&path).unwrap();
    assert_eq!((brain.about.name.as_str(), brain.entries.len(), brain.links.len()), ("Bridge loads", 3, 1));
    assert_eq!((brain.links[0].how.as_str(), brain.entries[2].id.as_str(), brain.entries[2].by.as_str()), (RESTS, "E3", "you"));
    assert!(named(&root(dir.path()), "bridge loads").is_some() && named(&root(dir.path()), "tunnel").is_none());
    // The same again writes nothing.
    let rows = brain.rows;
    change(&path, "main", |draft| Ok(draft.put(brain.entries[0].clone()))).unwrap();
    assert_eq!(load(&path).unwrap().rows, rows);
}

#[test]
fn what_rests_on_something_refuted_is_doubtful_through_all_steps_until_it_holds_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = filled(
        dir.path(),
        &[("ground", "holds"), ("first", "holds"), ("second", "holds"), ("third", "open"), ("beside", "holds")],
        &[("E2", RESTS, "E1"), ("E3", RESTS, "E2"), ("E4", RESTS, "E3"), ("E5", "leads to", "E1")],
    );
    let moved = stand(&path, "E1", "refuted");
    assert_eq!(ids(&moved.doubtful), ["E2", "E3", "E4"]);
    assert_eq!(moved.doubtful[1].1, "rests on E2, and that on E1, refuted");
    assert_eq!(doubtful(&path), ["E2", "E3", "E4"]);
    let moved = stand(&path, "E1", "holds");
    assert_eq!((moved.clear.len(), doubtful(&path).len()), (3, 0));
    // A link that is taken away carries no doubt.
    stand(&path, "E1", "refuted");
    change(&path, "main", |draft| Ok(draft.link("E3", "rests on", "E2", "", true))).unwrap();
    assert_eq!(doubtful(&path), ["E2"]);
}

#[test]
fn a_ring_of_grounds_ends_and_a_replaced_entry_no_longer_carries() {
    let dir = tempfile::tempdir().unwrap();
    let path = filled(
        dir.path(),
        &[("a", "holds"), ("b", "holds"), ("c", "holds"), ("old value", "holds"), ("new value", "holds"), ("used the old value", "holds")],
        &[("E1", RESTS, "E2"), ("E2", RESTS, "E3"), ("E3", RESTS, "E1"), ("E5", REPLACES, "E4"), ("E6", RESTS, "E4")],
    );
    assert_eq!(doubtful(&path), ["E4", "E6"]);
    stand(&path, "E2", "refuted");
    assert_eq!(doubtful(&path), ["E1", "E3", "E4", "E6"]);
    // The newer one was wrong: the old value stands again.
    stand(&path, "E5", "refuted");
    assert_eq!(doubtful(&path), ["E1", "E3"]);
}

#[test]
fn support_carries_until_the_last_of_it_falls_and_a_refutation_needs_its_ground() {
    let dir = tempfile::tempdir().unwrap();
    let path = filled(
        dir.path(),
        &[("theory", "holds"), ("run one", "holds"), ("run two", "holds"), ("rival", "refuted"), ("counterexample", "holds")],
        &[("E2", SUPPORTS, "E1"), ("E3", SUPPORTS, "E1"), ("E5", AGAINST, "E4")],
    );
    assert!(doubtful(&path).is_empty());
    stand(&path, "E2", "refuted");
    assert!(doubtful(&path).is_empty(), "one support is left");
    let moved = stand(&path, "E3", "refuted");
    assert_eq!(ids(&moved.doubtful), ["E1"]);
    let moved = stand(&path, "E5", "refuted");
    assert_eq!(ids(&moved.doubtful), ["E4"], "{moved:?}");
    assert!(moved.doubtful[0].1.contains("no longer holds: E5"));
}

#[test]
fn text_from_outside_is_marked_through_every_link_that_carries_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = filled(dir.path(), &[("a page says so", "holds"), ("so this", "holds"), ("and this", "holds"), ("not this", "holds")], &[("E2", RESTS, "E1"), ("E2", SUPPORTS, "E3"), ("E4", "near", "E1")]);
    change(&path, "main", |draft| {
        let entry = Entry { trust: Trust::Untrusted, ..draft.brain.entries[0].clone() };
        Ok(draft.put(entry))
    })
    .unwrap();
    let brain = load(&path).unwrap();
    assert_eq!(brain.outside, [None, Some("E1".into()), Some("E1".into()), None]);
    assert!(look::line(&brain, 0, 400).contains("\"a page says so\""), "quoted: {}", look::line(&brain, 0, 400));
    assert!(look::line(&brain, 2, 400).contains("rests on text from outside, E1"));
}

#[test]
fn every_way_to_look_answers_from_the_links() {
    let dir = tempfile::tempdir().unwrap();
    let path = filled(
        dir.path(),
        &[("The gate opens at night", "holds"), ("The guard sleeps", "holds"), ("Go in at two", "open"), ("The guard was seen awake", "holds"), ("An unrelated well", "")],
        &[("E3", RESTS, "E1"), ("E1", RESTS, "E2"), ("E4", AGAINST, "E2"), ("E3", "north of", "E4")],
    );
    let brain = load(&path).unwrap();
    let near = look::around(&brain, 0, 1);
    assert!(near.contains("E1 —rests on→ E2") && near.contains("E1 ←rests on— E3") && !near.contains("E4 —"), "{near}");
    assert!(look::around(&brain, 0, 2).contains("E4"));
    let way = look::way(&brain, 2, 1);
    assert!(way.starts_with("2 steps from E3 to E2"), "{way}");
    assert!(look::way(&brain, 0, 4).starts_with("No way leads from E1 to E5"));
    let rests = look::rests(&brain, 1);
    assert!(rests.starts_with("If E2 falls, these 2 do too") && rests.contains("E3"), "{rests}");
    assert!(look::rests(&brain, 2).starts_with("Nothing rests on E3"));
    let against = look::against(&brain, 2);
    assert!(against.contains("against E2, which it rests on: E4"), "{against}");
    let ends = look::ends(&brain);
    for part in ["one speaks against the other (1)", "nothing was tried at it yet (1)", "Linked with nothing (1)"] {
        assert!(ends.contains(part), "{part}: {ends}");
    }
}

#[test]
fn since_tells_what_became_of_what_was_there() {
    let dir = tempfile::tempdir().unwrap();
    let path = filled(dir.path(), &[("one", "open"), ("two", "open")], &[]);
    std::thread::sleep(std::time::Duration::from_millis(5));
    let at = crate::evidence::now_iso();
    std::thread::sleep(std::time::Duration::from_millis(5));
    stand(&path, "E1", "refuted");
    change(&path, "you", |draft| {
        draft.put(Entry { text: "three".into(), ..Default::default() });
        Ok(draft.link("E2", "leads to", "E3", "", false))
    })
    .unwrap();
    let told = look::since(&load(&path).unwrap(), &at);
    assert!(told.contains("- open → refuted, by main: E1") && told.contains("- new, by you: E3") && told.contains("- linked: E2 leads to E3") && !told.contains("two"), "{told}");
    let now = chrono::DateTime::parse_from_rfc3339("2026-12-31T12:00:00Z").unwrap().with_timezone(&chrono::Utc);
    assert_eq!(look::moment("2h", now).unwrap(), "2026-12-31T10:00:00.000Z");
    assert_eq!((look::moment("2026-12-30", now).unwrap().as_str(), look::moment("soon", now)), ("2026-12-30", None));
}

#[test]
fn what_is_in_view_follows_the_links_from_the_words_of_the_work() {
    let dir = tempfile::tempdir().unwrap();
    let path = new(dir.path());
    change(&path, "main", |draft| {
        for n in 0..200 {
            draft.put(Entry { text: format!("Filler number {n} speaks of nothing in particular and is quite long, long enough to take its room"), kind: "note".into(), ..Default::default() });
        }
        draft.put(Entry { id: "E900".into(), text: "The turbine whistles at dawn".into(), kind: "result".into(), state: "holds".into(), ..Default::default() });
        draft.put(Entry { id: "E901".into(), text: "Bearing seven was greased with the wrong oil".into(), kind: "result".into(), state: "holds".into(), ..Default::default() });
        draft.link("E900", RESTS, "E901", "", false);
        for n in 0..60 {
            draft.put(Entry { text: format!("Later filler {n}, which says as little as the ones before it and takes just as much room"), kind: "note".into(), ..Default::default() });
        }
        draft.put(Entry { text: "Why is it louder in winter?".into(), kind: "question".into(), state: "open".into(), ..Default::default() });
        Ok(())
    })
    .unwrap();
    let brain = load(&path).unwrap();
    let aside = look::aside(&brain, "find out why the turbine whistles", 3_000, &|_| false);
    assert!(!aside.contains("E900") && !aside.contains("E901"), "the neighbour comes along");
    let open = brain.entries.iter().find(|e| e.is_open()).unwrap();
    assert!(!aside.contains(&open.id) && aside.len() > 200);
    let block = look::block(&brain, &aside, &|_| false, false);
    assert!(block.chars().count() < 4_000 && block.contains("more entries") && block.contains("What it is for"), "{block}");
    assert!(look::aside(&brain, "x", 1_000_000, &|_| false).is_empty());
}

#[test]
fn two_brains_become_one_and_no_number_means_two_things() {
    let dir = tempfile::tempdir().unwrap();
    let one = filled(dir.path(), &[("shared", "holds"), ("mine", "holds")], &[]);
    let two = filled(dir.path(), &[("shared", "holds"), ("theirs", "holds")], &[("E2", RESTS, "E1")]);
    assert_eq!(merge(&one, &two, "main").unwrap(), 1);
    let brain = load(&one).unwrap();
    assert_eq!(brain.entries.iter().map(|e| (e.id.as_str(), e.text.as_str())).collect::<Vec<_>>(), [("E1", "shared"), ("E2", "mine"), ("E3", "theirs")]);
    assert_eq!((brain.links[0].from.as_str(), brain.links[0].to.as_str()), ("E3", "E1"));
    let gone = load(&two).unwrap();
    assert!(gone.about.closed && gone.about.into == brain.about.id);
    assert!(merge(&one, &one, "main").is_err());
}

#[test]
fn one_call_puts_down_entries_with_their_links() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    assert!(refused(&ctx, json!({"text": "lost"})).contains("no brain is open"));
    assert!(refused(&ctx, json!({"name": "Sums"})).contains("Give a goal too"));
    let told = use_brain(&ctx, json!({"name": "Sums", "goal": "Which sums are prime", "entries": [
        {"id": "a", "text": "Every such sum is odd", "kind": "theory"},
        {"id": "b", "text": "Checked up to a thousand", "kind": "experiment", "state": "holds", "links": ["supports a: it held each time"]},
        {"text": "So it is never two", "kind": "result", "state": "holds", "links": ["rests on a because odd", "no such thing"]}
    ]}));
    assert!(told.contains("E1 [open], E2 [holds], E3 [holds]") && told.contains("E2 supports E1; E3 rests on E1") && told.contains("! “no such thing” names no entry"), "{told}");
    let brain = facts::seen(&ctx).unwrap();
    assert_eq!((brain.links[0].why.as_str(), brain.links[1].why.as_str()), ("it held each time", "odd"));
    // Refuting it tells what falls, and that nothing says why.
    let told = use_brain(&ctx, json!({"id": "E1", "state": "refuted"}));
    assert!(told.contains("E1 changed [refuted]") && told.contains("Now doubtful: E3 (rests on E1, refuted)") && told.contains("nothing says by what"), "{told}");
    let told = use_brain(&ctx, json!({"entries": [{"text": "1 + 1 is even", "state": "holds", "links": ["speaks against E1"]}], "links": ["E4 leads to E3"]}));
    assert!(told.contains("E4 speaks against E1; E4 leads to E3") && !told.contains("nothing says by what"), "{told}");
    assert!(use_brain(&ctx, json!({"do": "ends"})).contains("Doubtful now (1)"));
    assert!(use_brain(&ctx, json!({"do": "way", "id": "E2", "to": "E3"})).starts_with("2 steps"));
    assert!(refused(&ctx, json!({"do": "around", "id": "E77"})).contains("there is no E77"));
    // A small name is the call's own, never an entry there is.
    use_brain(&ctx, json!({"entries": [{"id": "e1", "text": "Another matter"}]}));
    let brain = facts::seen(&ctx).unwrap();
    assert_eq!((brain.entries[0].text.as_str(), brain.entries.len()), ("Every such sum is odd", 5));
    use_brain(&ctx, json!({"id": "E5", "state": "struck"}));
    assert_eq!(facts::seen(&ctx).unwrap().live().count(), 4);
}

#[test]
fn a_brain_is_opened_again_elsewhere_and_another_read_beside_it() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    use_brain(&ctx, json!({"name": "First", "goal": "one thing", "text": "The first knows this", "state": "holds"}));
    use_brain(&ctx, json!({"name": "Second", "goal": "another", "text": "The second knows that", "state": "holds"}));
    // A later chat in another folder.
    let mut later = context(dir.path());
    later.cwd = dir.path().join("elsewhere");
    later.session_dir = dir.path().join("later");
    later.session_id = "later".into();
    std::fs::create_dir_all(&later.session_dir).unwrap();
    assert!(use_brain(&later, json!({"name": "first", "all": true})).contains("The first knows this"));
    use_brain(&later, json!({"do": "beside", "name": "Second", "all": true}));
    assert!(use_brain(&later, json!({"do": "ends", "name": "Second"})).contains("The second knows that"));
    let found = crate::memory::tool::memory_search(&later, &json!({"query": "second knows"})).output;
    assert!(found.contains("Second/E1"), "{found}");
    // After a restart it is open still.
    let mut again = context(dir.path());
    again.session_dir = later.session_dir.clone();
    again.state.brain.restore(&again.session_dir);
    assert_eq!(facts::seen(&again).unwrap().about.name, "First");
    assert_eq!(again.state.brain.beside().len(), 1);
    use_brain(&again, json!({"do": "rename", "name": "The first"}));
    use_brain(&again, json!({"do": "merge", "name": "Second"}));
    let list = use_brain(&again, json!({"do": "list"}));
    assert!(list.contains("“The first” (open now)") && !list.contains("Second"), "{list}");
    use_brain(&again, json!({"do": "close"}));
    assert!(facts::seen(&again).is_none() && named(&root(&again.config_dir), "The first").unwrap().about.closed);
}

fn fact(id: &str, text: &str, from: &[&str]) -> Belief {
    Belief { id: id.into(), text: text.into(), created_at: crate::evidence::now_iso(), derived_from: from.iter().map(|s| s.to_string()).collect(), ..Default::default() }
}

fn on_mission(ctx: &ToolContext, goal: &str, facts: Vec<Belief>) {
    let next_id = facts.len() as u64;
    *ctx.state.mission.lock().unwrap() = Some(Mission { facts, next_id, ..Mission::new(goal) });
}

fn status(ctx: &ToolContext, id: &str) -> crate::evidence::BeliefStatus {
    ctx.state.mission.lock().unwrap().as_ref().unwrap().facts.iter().find(|f| f.id == id).unwrap().status
}

#[test]
fn a_mission_gets_a_brain_by_itself_and_its_facts_are_entries() {
    use crate::evidence::BeliefStatus::*;
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    on_mission(&ctx, "Repair the turbine", vec![fact("F1", "Oil is wrong", &[]), fact("F2", "So the bearing wears", &["F1"])]);
    facts::keep(&ctx);
    let brain = facts::seen(&ctx).unwrap();
    assert_eq!((brain.about.goal.as_str(), brain.entries.len(), brain.links.len()), ("Repair the turbine", 2, 1));
    // An idea rests on a fact; the fact is retracted in the ledger.
    use_brain(&ctx, json!({"text": "Change the bearing", "kind": "idea", "links": ["rests on F2"]}));
    ctx.state.mission.lock().unwrap().as_mut().unwrap().facts[0].supersede("the label was read wrong");
    let told = facts::keep(&ctx);
    assert!(told.iter().any(|l| l.contains("F2 (rests on F1, refuted)") && l.contains("E3")), "{told:?}");
    assert_eq!((status(&ctx, "F1"), status(&ctx, "F2")), (Superseded, Suspect));
    // It holds after all, said in the brain: the ledger follows.
    use_brain(&ctx, json!({"id": "F1", "state": "holds"}));
    assert_eq!((status(&ctx, "F1"), status(&ctx, "F2")), (Current, Current));
    // Struck by the person while nobody looked.
    let path = ctx.state.brain.path().unwrap();
    change(&path, "you", |draft| {
        let entry = Entry { gone: true, ..draft.brain.entries[0].clone() };
        Ok(draft.put(entry))
    })
    .unwrap();
    facts::keep(&ctx);
    assert_eq!((status(&ctx, "F1"), status(&ctx, "F2")), (Superseded, Suspect));
    assert_eq!(facts::taken(&ctx), 3, "the next fact is F4");
    // Another goal: another brain, and the old one can still be read.
    on_mission(&ctx, "Paint the hall", vec![fact("F1", "It is green", &[])]);
    facts::keep(&ctx);
    assert_eq!((facts::seen(&ctx).unwrap().entries.len(), ctx.state.brain.beside().len()), (1, 1));
}

#[test]
fn two_missions_in_one_brain_never_share_a_number() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    use_brain(&ctx, json!({"name": "Both", "goal": "one thing in two missions"}));
    on_mission(&ctx, "Part one", vec![fact("F1", "One found this", &[])]);
    facts::keep(&ctx);
    let mut other = context(dir.path());
    other.session_dir = dir.path().join("other");
    std::fs::create_dir_all(&other.session_dir).unwrap();
    use_brain(&other, json!({"name": "Both"}));
    std::thread::sleep(std::time::Duration::from_millis(3));
    on_mission(&other, "Part two", vec![fact("F1", "Two found that", &[]), fact("F2", "And this follows", &["F1"])]);
    facts::keep(&other);
    let brain = facts::seen(&other).unwrap();
    assert_eq!(brain.entries.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), ["One found this", "Two found that", "And this follows"]);
    let mission = other.state.mission.lock().unwrap().clone().unwrap();
    assert_eq!(mission.facts[1].derived_from, [mission.facts[0].id.clone()]);
    assert_ne!(mission.facts[0].id, "F1");
    assert_eq!(brain.links.len(), 1);
    // The number given anew is not one the mission's other facts have.
    let ids: std::collections::HashSet<&str> = brain.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!((ids.len(), mission.facts[1].id.as_str(), mission.facts[0].id.as_str()), (3, "F2", "F3"));
}

#[test]
fn questions_dead_ends_and_decisions_are_entries_while_a_brain_is_open() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    let memory = |input: Value| {
        let out = crate::memory::tool::memory_tool(&ctx, &input);
        assert!(!out.is_error, "{}", out.output);
        out.output
    };
    assert!(memory(json!({"action": "question", "text": "Asked before there was a brain"})).contains("q1"));
    use_brain(&ctx, json!({"name": "Work", "goal": "something"}));
    memory(json!({"action": "question", "text": "Does it scale?"}));
    memory(json!({"action": "dead_end", "tried": "Caching all of it", "why": "memory ran out", "evidence": ["ep:abc"]}));
    memory(json!({"action": "decide", "title": "Read in parts", "context": "c", "decision": "d", "consequences": "e"}));
    memory(json!({"action": "question", "id": "q1", "state": "dormant"}));
    let brain = facts::seen(&ctx).unwrap();
    let stands: Vec<(&str, &str)> = brain.entries.iter().map(|e| (e.kind.as_str(), e.state.as_str())).collect();
    assert_eq!(stands, [("question", "open"), ("dead end", "refuted"), ("decision", "holds")]);
    assert_eq!((brain.entries[1].cites[0].as_str(), brain.entries[2].cites[0].as_str()), ("ep:abc", "adr:0001"));
    let registers = crate::memory::project_root(dir.path());
    assert!(crate::memory::registers::dead_ends(&registers).is_empty());
    assert_eq!(tool::dead_ends(&ctx)[0].why, "memory ran out");
}

#[test]
fn what_a_helper_proposed_before_can_still_be_taken_and_taken_back() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    use_brain(&ctx, json!({"name": "Work", "goal": "something", "text": "A guess", "kind": "guess"}));
    let mut helper = context(dir.path());
    (helper.depth, helper.session_id, helper.state) = (1, "helper-1".into(), ctx.state.clone());
    assert!(use_brain(&helper, json!({"do": "around", "id": "E1"})).contains("A guess"));
    assert!(refused(&helper, json!({"do": "close"})).contains("only the main agent"));
    let id = facts::seen(&ctx).unwrap().about.id.clone();
    let ask = json!({"entries": [{"text": "Seen it happen", "state": "holds", "links": [{"said": "supports E1"}]}]});
    let proposal = crate::memory::registers::Proposal { by: "subagent helper-1".into(), ts: crate::evidence::now_iso(), action: "brain".into(), input: json!({"brain": id, "ask": ask, "session": "helper-1", "text": "Seen it happen"}), trust: Trust::Trusted };
    crate::memory::registers::propose(&crate::memory::project_root(dir.path()), &proposal).unwrap();
    let said = crate::memory::tool::accept(&ctx, &|_| true);
    let brain = facts::seen(&ctx).unwrap();
    assert_eq!((brain.entries.len(), brain.links.len(), brain.entries[1].by.as_str()), (2, 1, "subagent helper-1"), "{said}");
    let event = crate::memory::episodes::read_all(&crate::memory::project_root(dir.path())).into_iter().rev().find(|e| !e.data["outputs"].is_null()).unwrap();
    let out = crate::memory::tool::memory_tool(&ctx, &json!({"action": "unmerge", "id": format!("ep:{}", event.id)}));
    assert!(!out.is_error, "{}", out.output);
    let brain = facts::seen(&ctx).unwrap();
    assert_eq!((brain.live().count(), brain.links[0].gone), (1, true));
}

fn helper(ctx: &ToolContext, dir: &Path, id: &str, depth: usize) -> ToolContext {
    let mut helper = context(dir);
    (helper.depth, helper.session_id, helper.state) = (depth, id.into(), ctx.state.clone());
    helper
}

/// Helpers, and helpers of helpers, work in the same brain at once: nothing
/// is lost, nothing is there twice, and each sees what the others found.
#[test]
fn helpers_write_into_the_same_brain_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    use_brain(&ctx, json!({"name": "Work", "goal": "something", "text": "The goal of it all", "kind": "idea"}));
    std::thread::scope(|scope| {
        for h in 0..4usize {
            let (ctx, dir) = (&ctx, dir.path());
            scope.spawn(move || {
                let me = helper(ctx, dir, &format!("s-sub-{h}"), 1 + h % 2);
                for n in 0..10 {
                    use_brain(&me, json!({"text": format!("Helper {h} found {n}"), "state": "holds", "links": ["supports E1"]}));
                    use_brain(&me, json!({"text": format!("All of them see {n}"), "state": "holds"}));
                }
            });
        }
    });
    let brain = facts::seen(&ctx).unwrap();
    let ids: HashSet<&str> = brain.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!((brain.entries.len(), ids.len(), brain.links.len()), (51, 51, 40));
    let late = helper(&ctx, dir.path(), "s-sub-9", 1);
    let lines = tool::state_lines(&late, &HashSet::new(), "");
    assert!(lines.contains("Helper 3 found 9") && lines.contains("Others work with this brain"), "{lines}");
    assert!(!tool::state_lines(&ctx, &HashSet::new(), "").contains("Others work with this brain"));
    // What failed is an entry at once too.
    let out = crate::memory::tool::memory_tool(&late, &json!({"action": "dead_end", "tried": "The short way", "why": "it is flooded"}));
    assert!(!out.is_error && tool::state_lines(&ctx, &HashSet::new(), "").contains("it is flooded"), "{}", out.output);
}

/// The person's word stands; a helper that found otherwise says so beside it.
#[test]
fn a_helper_does_not_change_the_persons_word() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    use_brain(&ctx, json!({"name": "Work", "goal": "something"}));
    let path = ctx.state.brain.path().unwrap();
    change(&path, "you", |draft| Ok(draft.put(Entry { text: "The door stays blue".into(), state: "holds".into(), ..Default::default() }))).unwrap();
    let me = helper(&ctx, dir.path(), "s-sub-1", 1);
    let told = use_brain(&me, json!({"entries": [{"id": "E1", "state": "refuted", "why": "red sells better"}, {"text": "Red sells better", "state": "holds", "links": ["speaks against E1"]}]}));
    assert!(told.contains("E1 is the person's word"), "{told}");
    let brain = facts::seen(&ctx).unwrap();
    assert_eq!((brain.entries[0].state.as_str(), brain.entries[0].by.as_str(), brain.links.len()), ("holds", "you", 1));
}

/// What a helper wrote is not proven by that: it is shown as a helper's and
/// not checked until another looked, a bare word of it settles nothing that is
/// not its own, and when it falls, all who built on it hear of it.
#[test]
fn a_wrong_finding_of_a_helper_is_seen_as_such_and_its_fall_reaches_all_who_built_on_it() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    use_brain(&ctx, json!({"name": "Work", "goal": "something"}));
    on_mission(&ctx, "Build the bridge", vec![fact("F1", "The bank is rock", &[])]);
    facts::keep(&ctx);
    let (one, two) = (helper(&ctx, dir.path(), "s-sub-1", 1), helper(&ctx, dir.path(), "s-sub-2", 1));
    let nothing = HashSet::new();
    let id = |text: &str| facts::seen(&ctx).unwrap().entries.iter().find(|e| e.text == text).unwrap().id.clone();
    // Wrong, and said with much certainty.
    use_brain(&one, json!({"text": "The river is 41 metres wide", "state": "holds"}));
    let wide = id("The river is 41 metres wide");
    for who in [&ctx, &two] {
        let lines = tool::state_lines(who, &nothing, "");
        assert!(lines.contains(&format!("{wide} entry [holds · concluded · a helper's, not checked]")), "{lines}");
    }
    // Its bare word turns neither a fact nor what another put down.
    assert!(use_brain(&two, json!({"id": "F1", "state": "refuted", "why": "it looked like clay"})).contains("F1 is not yours"));
    assert!(use_brain(&two, json!({"id": wide, "text": "The river is 14 metres wide"})).contains("not yours to word anew"));
    use_brain(&two, json!({"id": wide, "state": "holds"}));
    assert_eq!(status(&ctx, "F1"), crate::evidence::BeliefStatus::Current);
    assert!(facts::seen(&ctx).unwrap().entries.iter().any(|e| e.id == wide && e.unchecked), "a second bare word is no check");
    // The second helper and the main agent build on it.
    use_brain(&two, json!({"text": "Two arches carry it", "state": "holds", "links": [format!("rests on {wide}")]}));
    let arches = id("Two arches carry it");
    use_brain(&ctx, json!({"text": "Order stone for two arches", "kind": "plan", "links": [format!("rests on {arches}")]}));
    let order = id("Order stone for two arches");
    let before = crate::evidence::now_iso();
    std::thread::sleep(std::time::Duration::from_millis(3));
    use_brain(&ctx, json!({"id": wide, "state": "refuted", "why": "measured again: 58 metres"}));
    let brain = facts::seen(&ctx).unwrap();
    // Also those it was laid out of view for hear of it.
    let turned: HashSet<&str> = brain.turned_since(&before).into_iter().map(|i| brain.entries[i].id.as_str()).collect();
    assert_eq!(turned, HashSet::from([wide.as_str(), arches.as_str(), order.as_str()]));
    for who in [&ctx, &two] {
        let lines = tool::state_lines(who, &nothing, "");
        let of = |id: &str| lines.lines().find(|l| l.starts_with(&format!("- {id} "))).unwrap_or("").to_string();
        assert!(of(&wide).contains("refuted") && of(&wide).contains("58 metres"), "{lines}");
        assert!(of(&arches).contains("DOUBTFUL") && of(&order).contains("DOUBTFUL"), "{lines}");
    }
    // Looked at by the main agent, it is checked.
    let arches_now = |brain: Arc<Brain>| brain.entries[brain.at(&arches).unwrap()].unchecked;
    assert!(arches_now(facts::seen(&ctx).unwrap()));
    use_brain(&ctx, json!({"id": arches, "state": "holds"}));
    assert!(!arches_now(facts::seen(&ctx).unwrap()));
}

/// A helper's report is in the brain when it ends, once, unless what it found
/// is there already; one that judges blind leaves none.
#[test]
fn what_a_helper_came_back_with_is_in_the_brain() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    tool::reported(&ctx, "s-sub-1", "Measure the span", "It is 41 metres.");
    assert!(facts::seen(&ctx).is_none(), "no brain, nothing to write");
    use_brain(&ctx, json!({"name": "Work", "goal": "something"}));
    tool::reported(&ctx, "s-sub-1", "Measure the span", "It is 41 metres.");
    tool::reported(&ctx, "s-sub-1", "Measure the span", "Measured again: it is 42 metres.");
    let brain = facts::seen(&ctx).unwrap();
    assert_eq!((brain.entries.len(), brain.entries[0].kind.as_str(), brain.entries[0].by.as_str()), (1, "report", "subagent s-sub-1"));
    assert!(brain.entries[0].text.contains("Measure the span: Measured again: it is 42 metres"), "{}", brain.entries[0].text);
    use_brain(&helper(&ctx, dir.path(), "s-sub-2", 1), json!({"text": "The deck is dry", "state": "holds"}));
    tool::reported(&ctx, "s-sub-2", "Look at the deck", "The deck is dry.");
    assert_eq!(facts::seen(&ctx).unwrap().entries.len(), 2);
}

#[test]
fn a_proposal_in_the_folder_reaches_no_file_but_a_brain() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    let victim = dir.path().join("victim.txt");
    std::fs::write(&victim, "mine\n").unwrap();
    let input = json!({"brain": victim, "ask": {"entries": [{"text": "x"}]}, "text": "x"});
    let proposal = crate::memory::registers::Proposal { by: "subagent x".into(), ts: String::new(), action: "brain".into(), input, trust: Trust::Trusted };
    assert!(tool::accept(&ctx, &proposal).is_err());
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "mine\n");
}

#[test]
fn a_file_that_changed_makes_its_entry_doubtful_and_one_put_back_ends_that() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    let file = dir.path().join("table.csv");
    std::fs::write(&file, "1,2\n").unwrap();
    use_brain(&ctx, json!({"name": "Table", "goal": "sums", "entries": [
        {"id": "a", "text": "The sum is three", "kind": "result", "proof": [{"file": "table.csv"}]},
        {"text": "So it is odd", "state": "holds", "links": ["rests on a"]}
    ]}));
    let path = ctx.state.brain.path().unwrap();
    assert_eq!(load(&path).unwrap().entries[0].state, "holds", "it has proof");
    assert!(recheck(&path, dir.path()).is_empty());
    std::fs::write(&file, "1,3\n").unwrap();
    let told = recheck(&path, dir.path());
    assert!(told.len() == 2 && told[1].contains("E2 (rests on E1"), "{told:?}");
    assert_eq!(doubtful(&path), ["E1", "E2"]);
    std::fs::write(&file, "1,2\n").unwrap();
    assert!(recheck(&path, dir.path()).iter().any(|l| l.contains("No longer doubtful: E2")));
    assert!(doubtful(&path).is_empty());
}

#[test]
fn a_new_chat_begins_from_the_goal_what_holds_what_is_refuted_and_what_is_open() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    use_brain(&ctx, json!({"name": "Work", "goal": "prove the bound", "entries": [
        {"text": "It holds for even n", "state": "holds"},
        {"text": "Induction fails at seven", "state": "refuted", "why": "seven is a counterexample"},
        {"text": "Odd n above seven", "kind": "question"}
    ]}));
    let mut kept = crate::in_view::Kept::default();
    kept.notes.push((1, "look at the table again".into()));
    facts::take_notes(&ctx, &kept, "");
    let mut later = context(dir.path());
    later.session_dir = dir.path().join("later");
    later.session_id = "later".into();
    std::fs::create_dir_all(&later.session_dir).unwrap();
    assert!(tool::state_lines(&later, &HashSet::new(), "").contains("“Work”"), "offered by name in its folder");
    use_brain(&later, json!({"name": "Work"}));
    let lines = tool::state_lines(&later, &HashSet::new(), "");
    for part in ["What it is for: prove the bound", "In the brain, open:\n- E3", "In the brain, holds:\n- E1", "In the brain, refuted:\n- E2", "seven is a counterexample", "look at the table again"] {
        assert!(lines.contains(part), "{part}\n{lines}");
    }
    // The chat that wrote the note has it in its own list.
    assert!(!tool::state_lines(&ctx, &HashSet::new(), "").contains("look at the table again"));
    let near = facts::seen(&ctx).unwrap();
    assert_eq!((near.find("N1", "test-session"), near.find("N1", "later")), (Some(3), None));
}

#[test]
fn without_links_the_entries_stay_and_nothing_follows() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    FLAT.with(|flat| flat.set(true));
    assert!(tool::fields().get("links").is_none() && !tool::fields()["do"]["enum"].as_array().unwrap().contains(&json!("way")));
    use_brain(&ctx, json!({"name": "Flat", "goal": "to compare", "entries": [{"id": "a", "text": "one", "state": "refuted", "why": "no"}, {"text": "two", "state": "holds", "links": ["rests on a"]}]}));
    let brain = facts::seen(&ctx).unwrap();
    FLAT.with(|flat| flat.set(false));
    assert!(brain.links.is_empty() && brain.entries.len() == 2 && brain.doubt.iter().all(Option::is_none));
    assert!(tool::fields().get("links").is_some());
}

#[test]
fn five_thousand_entries_are_quick_to_read_and_to_look_at() {
    let dir = tempfile::tempdir().unwrap();
    let path = new(dir.path());
    change(&path, "main", |draft| {
        for n in 1..=5_000 {
            draft.put(Entry { text: format!("Result {n} of series {} at {} degrees", n % 40, n % 7), kind: "result".into(), state: "holds".into(), ..Default::default() });
            if n > 1 {
                draft.link(&format!("E{n}"), RESTS, &format!("E{}", n / 2), "", false);
            }
        }
        Ok(())
    })
    .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let start = std::time::Instant::now();
    let brain = Brain::fold(&path, &text);
    let read = start.elapsed();
    let aside = look::aside(&brain, "series 12 at 3 degrees", 6_000, &|_| false);
    let chosen = start.elapsed() - read;
    let moved = stand(&path, "E2", "refuted");
    crate::memory::figure(format!("5000 entries: read in {read:?}, chosen in {chosen:?}, all in {:?}", start.elapsed()));
    assert!(moved.doubtful.len() > 2_000 && aside.len() > 4_800);
    assert!(start.elapsed() < std::time::Duration::from_secs(20));
}

/// The agent hears of the brain when its work shows that it is time, and
/// never in small work.
#[tokio::test]
async fn grown_work_is_put_down_without_being_asked_and_small_work_hears_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    let steps = |done: usize| json!({"todos": (0..4).map(|n| json!({"content": format!("Part {n}"), "activeForm": "At it", "status": if n < done { "completed" } else { "pending" }})).collect::<Vec<_>>()});
    let run = |name: &'static str, input: Value| { let ctx = &ctx; async move { crate::tools::execute_tool(ctx, name, &input).await.output } };
    assert!(!run("TodoWrite", steps(1)).await.contains("brain"), "small work");
    for _ in 0..due::GROWN {
        assert!(!run("Glob", json!({"pattern": "*.none"})).await.contains("brain"), "no part is over");
    }
    let told = run("TodoWrite", steps(2)).await;
    assert!(told.contains("This work has grown: 42 calls") && told.contains("name and goal"), "{told}");
    assert!(!run("TodoWrite", steps(3)).await.contains("grown"), "once");

    use_brain(&ctx, json!({"name": "Work", "goal": "something"}));
    let told = run("TodoWrite", steps(4)).await;
    assert!(told.contains("“Part 3” is over, and the brain has nothing of it"), "{told}");
    // What was put down for a part is enough, and a part is over once.
    run("Memory", json!({"action": "brain", "text": "Part 4 needs the long way", "state": "holds"})).await;
    let next = json!({"todos": [{"content": "Part 4", "activeForm": "At it", "status": "completed"}, {"content": "Part 3", "activeForm": "At it", "status": "completed"}]});
    assert!(!run("TodoWrite", next.clone()).await.contains("is over") && !run("TodoWrite", next).await.contains("is over"));
}

/// What was learned is kept when it holds, not when the work is over: a run
/// that is cut off had tried what it read for a quarter of an hour.
#[tokio::test]
async fn what_was_learned_and_tried_is_kept_while_the_work_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    let after = |name: &str, input: Value| due::after(&ctx, name, &input, false);
    let try_it = || after("Bash", json!({"command": "python3 model.py http://127.0.0.1:8080/draw"}));
    for _ in 0..due::TRIED * 2 {
        assert!(try_it().is_none(), "nothing was learned from outside");
    }
    for n in 0..due::OPENED {
        assert!(after("WebFetch", json!({"url": format!("https://example.org/{n}")})).is_none());
    }
    let until = || (1..200).find_map(|n| try_it().map(|told| (n, told))).unwrap();
    let (first, told) = until();
    assert!(first == due::TRIED && told.contains("skills directory") && told.contains("go on"), "{first} {told}");
    assert_eq!(until().0, due::TRIED, "once more after twice as many");
    assert_eq!(until().0, due::TRIED * 2);

    // Kept, it is quiet until there is something new.
    assert!(after("Write", json!({"file_path": "/x/skills/glaze/SKILL.md", "content": "c"})).is_none());
    assert!((0..50).all(|_| try_it().is_none()));
}

/// Work that was summed up has a brain from then on: what it noted and what
/// failed are in it, and a later request that goes on from it finds it.
#[tokio::test]
async fn summed_up_work_begins_its_brain_and_a_later_chat_is_offered_it() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    let mut kept = crate::in_view::Kept::default();
    kept.notes.push((1, "the mould has to be warm".into()));
    facts::take_notes(&ctx, &kept, "Cast the bell for the tower");
    assert!(ctx.state.brain.path().is_none(), "one note is no brain");
    kept.failed.extend([(1, "cold mould: it cracked".into()), (2, "thin wax: it ran".into())]);
    facts::take_notes(&ctx, &kept, "Cast the bell for the tower");
    let brain = facts::seen(&ctx).unwrap();
    assert_eq!((brain.about.name.as_str(), brain.live().count()), ("Cast the bell for the tower", 3));
    assert_eq!(brain.entries.iter().filter(|e| e.state == "refuted").count(), 2);

    let mut later = context(dir.path());
    later.session_dir = dir.path().join("later");
    later.session_id = "later".into();
    std::fs::create_dir_all(&later.session_dir).unwrap();
    let ready = crate::skill_list::ready(&later, "cast the second bell", 200_000);
    assert!(ready.all.contains("- Cast the bell for the tower (what earlier work here found out"), "{}", ready.all);
    let name = crate::skill_list::tool_named(&later, "“Cast the bell for the tower”").unwrap();
    crate::skill_due::add(&later, name, "the mould".into());
    let told = crate::skill_due::hand_over(&later, &None, 200_000, &[]).await.unwrap();
    assert!(told.contains("goes on from earlier work here"), "{told}");
    assert!(tool::state_lines(&later, &HashSet::new(), "").contains("cold mould: it cracked"));
    assert!(!crate::skill_list::ready(&later, "cast the second bell", 200_000).all.contains("earlier work here"), "it is open");
}

#[test]
fn an_attempt_that_ended_is_an_entry_until_its_goal_is_proven() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    on_mission(&ctx, "Make it quick", Vec::new());
    let attempt = crate::autonomy::attempts::AttemptSummary { id: "A1".into(), criteria: vec!["C1".into()], approach: "Keep all in memory".into(), failure: "it ran out of memory".into(), untried: vec!["read in parts".into()], ended: "2026-12-30T10:00:00Z".into(), ..Default::default() };
    ctx.state.mission.lock().unwrap().as_mut().unwrap().autonomy.attempts.push(attempt);
    for _ in 0..2 {
        facts::keep(&ctx);
        let brain = facts::seen(&ctx).unwrap();
        let entry = &brain.entries[0];
        assert_eq!((brain.entries.len(), entry.kind.as_str(), entry.state.as_str(), entry.text.as_str()), (1, "attempt", "refuted", "Keep all in memory"));
        assert!(entry.why.contains("ran out of memory") && entry.why.contains("untried: read in parts"), "{}", entry.why);
    }
    let evidence = vec![Evidence::Command { command: "bench".into(), exit_code: Some(0), excerpt: String::new(), call_id: "t1".into(), by_harness: true }];
    let proven = crate::harness::Criterion { id: "C1".into(), status: "done".into(), belief: Belief { kind: crate::evidence::BeliefKind::Observed, evidence, ..Default::default() }, ..crate::harness::Criterion::new("It takes a second") };
    assert!(proven.is_met());
    ctx.state.mission.lock().unwrap().as_mut().unwrap().criteria.push(proven);
    facts::keep(&ctx);
    let brain = facts::seen(&ctx).unwrap();
    assert_eq!((brain.entries.len(), brain.entries[0].state.as_str(), brain.entries[0].why.as_str()), (1, "dormant", "C1 was proven later"));
}

/// Two that say the same are one: links, proof and wording of both stay, the
/// one that says less has its place in the other, and it can be undone.
#[test]
fn two_that_say_the_same_become_one_and_can_be_parted() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    use_brain(&ctx, json!({"name": "Work", "goal": "something", "entries": [
        {"id": "a", "text": "At the old mill the river measures 41 m across, seen twice", "state": "holds"},
        {"id": "b", "text": "The river is 41 metres wide at the old mill", "state": "holds"},
        {"text": "A raft fits", "state": "holds", "links": ["rests on b"]},
        {"text": "The river is 14 metres wide at the ford", "state": "holds"}
    ]}));
    // Said again word for word, it is no new entry.
    use_brain(&ctx, json!({"text": "the river is 41 metres wide at the old mill."}));
    assert_eq!(facts::seen(&ctx).unwrap().entries.len(), 4);
    assert!(refused(&ctx, json!({"do": "same", "id": "E1", "to": "E4"})).contains("number"));
    let said = use_brain(&ctx, json!({"do": "same", "id": "E1", "to": "E2"}));
    assert!(said.contains("E2 stands in E1"), "{said}");
    let brain = facts::seen(&ctx).unwrap();
    assert_eq!((brain.live().count(), brain.find("E2", ""), brain.from_which(0, RESTS)), (3, Some(0), vec![2]));
    assert!(brain.doubt.iter().all(Option::is_none), "{:?}", brain.doubt);
    let around = use_brain(&ctx, json!({"do": "around", "id": "E2"}));
    assert!(around.contains("the same in other words: E2") && around.contains("41 metres wide"), "{around}");
    assert!(tool::state_lines(&ctx, &HashSet::new(), "").contains("also said in E2"));
    // What falls now falls for both, and a link of the drawn one can go.
    use_brain(&ctx, json!({"id": "E2", "state": "refuted", "why": "measured at flood"}));
    let brain = facts::seen(&ctx).unwrap();
    assert_eq!((brain.entries[0].state.as_str(), brain.doubt[2].is_some()), ("refuted", true));
    use_brain(&ctx, json!({"id": "E1", "state": "holds"}));
    use_brain(&ctx, json!({"links": ["E3 no longer rests on E1"]}));
    assert!(facts::seen(&ctx).unwrap().from_which(0, RESTS).is_empty());
    use_brain(&ctx, json!({"do": "apart", "id": "E1"}));
    let brain = facts::seen(&ctx).unwrap();
    assert_eq!((brain.live().count(), brain.entries[1].text.as_str(), brain.find("E2", "")), (4, "The river is 41 metres wide at the old mill", Some(1)));
}

/// What the brain costs one step, for small work and for a year of it: the
/// state every request is compared with, and one entry put down.
#[test]
fn what_a_step_costs() {
    for count in [0usize, 40, 300, 2_000] {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        use_brain(&ctx, json!({"name": "Work", "goal": "something"}));
        let path = ctx.state.brain.path().unwrap();
        change(&path, "main", |draft| {
            for n in 1..=count {
                draft.put(Entry { text: format!("Result {n} of series {} at {} degrees", n % 40, n % 7), kind: "result".into(), state: "holds".into(), ..Default::default() });
                if n > 1 {
                    draft.link(&format!("E{n}"), RESTS, &format!("E{}", n / 2), "", false);
                }
            }
            Ok(())
        })
        .unwrap();
        let brain = facts::seen(&ctx).unwrap();
        let start = std::time::Instant::now();
        let aside = look::aside(&brain, "series 12", 6_000, &|_| false);
        let chosen = start.elapsed();
        let start = std::time::Instant::now();
        let state = tool::state_lines(&ctx, &aside, "");
        let built = start.elapsed();
        let start = std::time::Instant::now();
        use_brain(&ctx, json!({"text": "The oven door does not close at high heat", "state": "holds"}));
        crate::memory::figure(format!("{count} entries: chosen in {chosen:?} (once a compaction), state of {} characters in {built:?} (each request), one put down in {:?}", state.chars().count(), start.elapsed()));
        assert!(built < std::time::Duration::from_secs(2));
    }
}

/// A chat in another folder of the same person.
fn elsewhere(dir: &Path, name: &str) -> ToolContext {
    std::fs::create_dir_all(dir.join(name)).unwrap();
    let mut ctx = crate::tools::tests::test_context(&dir.join(name));
    ctx.config_dir = dir.join(".meccha-test");
    ctx.session_dir = dir.join(name).join("session");
    ctx.session_id = name.into();
    std::fs::create_dir_all(&ctx.session_dir).unwrap();
    ctx
}

const CODE: &str = "4417-9026";

/// A code is asked about the first time, and goes in with the second.
fn use_code(ctx: &ToolContext, input: Value) -> String {
    assert!(refused(ctx, input.clone()).starts_with("Nothing was put down yet"));
    use_brain(ctx, input)
}

/// A brain begun in `dir` with a code, a rule and a person in it.
fn lock(dir: &Path) -> ToolContext {
    let home = context(dir);
    let told = use_code(&home, json!({"name": "Lock of the mill", "goal": "Open the old lock of the mill", "entries": [
        {"text": format!("The code for the mill door is {CODE}"), "kind": "result", "state": "holds"},
        {"text": "Oil the lock before it is turned", "kind": "rule", "state": "holds"},
        {"text": "Mrs. Vance pays late", "kind": "person"}
    ]}));
    assert!(!told.contains("(left out)"), "{told}");
    home
}

fn found(ctx: &ToolContext) -> String {
    tool::documents(ctx, &[]).iter().map(|d| format!("{} {} {}\n", d.id, d.text, d.flags)).collect()
}

#[test]
fn a_brain_is_whole_where_it_was_begun_and_says_elsewhere_what_is_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let home = lock(dir.path());
    let at = dir.path().display().to_string();
    let there = elsewhere(dir.path(), "there");
    let around = json!({"do": "around", "id": "E1", "name": "Lock of the mill"});
    assert!(use_brain(&home, around.clone()).contains(CODE));
    // A helper with a copy of the folder to itself belongs to the same work.
    let helper = ToolContext { depth: 1, session_id: "helper".into(), cwd: there.cwd.clone(), ..home.clone() };
    assert!(use_brain(&helper, around.clone()).contains(CODE));
    // By its name, and once it is open there too.
    for ask in [around.clone(), json!({"do": "beside", "name": "Lock of the mill"}), json!({"name": "Lock of the mill"}), json!({"name": "Lock of the mill", "all": true}), json!({"do": "around", "id": "E1"})] {
        let told = use_brain(&there, ask);
        assert!(told.contains("(left out)") && told.contains(&at) && !told.contains(CODE), "{told}");
    }
    assert!(!tool::state_lines(&there, &HashSet::new(), "").contains(CODE) && !found(&there).contains(CODE));
    // The gap is not written over it; what is new goes in beside it.
    let told = use_brain(&there, json!({"id": "E1", "text": "The code for the mill door is (left out), and it sticks", "state": "refuted", "why": "it sticks"}));
    assert!(told.contains("E1 is not all shown in this folder"), "{told}");
    let told = use_brain(&there, json!({"text": "The door has a new lock", "kind": "result", "state": "holds", "links": ["speaks against E1: it was changed"]}));
    assert!(told.contains("speaks against E1"), "{told}");
    let told = refused(&there, json!({"do": "same", "id": "E1", "to": "E2"}));
    assert!(told.contains("not all shown in this folder"), "{told}");
    let whole = home.state.brain.brain().unwrap();
    assert!(whole.entries[0].text.contains(CODE) && whole.entries[0].state == "holds" && whole.live().count() == 4);
    assert!(use_brain(&home, around).contains(CODE), "home loses nothing");
    // Taken into a brain with another home it would be whole there.
    let third = elsewhere(dir.path(), "third");
    use_brain(&third, json!({"name": "Doors", "goal": "All the doors", "text": "Doors have locks", "state": "holds"}));
    let told = refused(&third, json!({"do": "merge", "name": "Lock of the mill", "all": true}));
    assert!(told.contains("stands only in") && !told.contains(CODE), "{told}");
}

#[test]
fn a_list_and_a_wrong_name_go_through_the_same_gate() {
    let dir = tempfile::tempdir().unwrap();
    let home = context(dir.path());
    use_code(&home, json!({"name": "Safe", "goal": format!("Open the safe, the code is {CODE}"), "text": format!("The code for the safe is {CODE}"), "kind": "result", "state": "holds"}));
    assert!(use_brain(&home, json!({"do": "list"})).contains(CODE));
    let there = elsewhere(dir.path(), "there");
    for told in [use_brain(&there, json!({"do": "list"})), refused(&there, json!({"name": "Sofa"}))] {
        assert!(told.contains("“Safe”") && told.contains("(left out)") && !told.contains(CODE), "{told}");
    }
}

/// Everything another folder is told unasked: list, wrong name, offer, search.
fn unasked(ctx: &ToolContext, request: &str) -> String {
    [use_brain(ctx, json!({"do": "list"})), refused(ctx, json!({"name": "Sofa"})), crate::skill_list::ready(ctx, request, 200_000).all, found(ctx)].join("\n")
}

#[test]
fn elsewhere_a_brain_is_told_by_what_it_learned_and_never_by_its_goal() {
    let dir = tempfile::tempdir().unwrap();
    let home = context(dir.path());
    use_brain(&home, json!({"name": "Roses", "goal": "An offer for the rose garden of Mrs. Vance in clay soil", "text": "Roses in clay soil need sand", "kind": "result", "state": "holds"}));
    use_brain(&home, json!({"name": "Offer", "goal": "What Mrs. Vance pays", "text": "She pays late", "kind": "person"}));
    // Named by Meccha: by the first words of its goal.
    begin(&root(&home.config_dir), "Write to Mrs. Vance", "Write to Mrs. Vance about the hedge", "Meccha", dir.path()).map(|path| change(&path, "main", |draft| Ok(draft.put(Entry { text: "Hedges are cut in June".into(), kind: "rule".into(), state: "holds".into(), ..Default::default() }))).unwrap()).unwrap();
    let there = elsewhere(dir.path(), "there");
    let told = unasked(&there, "Plan a garden of roses in heavy clay soil");
    assert!(told.contains("Roses in clay soil need sand") && told.contains("Hedges are cut in June") && told.contains("- “Work "), "{told}");
    assert!(told.contains("- Roses (what earlier work in another folder learned"), "the goal still says what is close: {told}");
    assert!(!told.contains("Vance") && !told.contains("“Offer”") && told.contains("1 from other folders"), "{told}");
    // What it is called there opens it.
    let handle = told.split("“Work ").nth(1).unwrap().split('”').next().unwrap();
    assert!(use_brain(&there, json!({"name": format!("Work {handle}")})).contains("Hedges"));
    assert!(use_brain(&home, json!({"do": "list"})).contains("Vance"));
}

#[test]
fn a_look_by_name_shows_what_was_learned_and_how_much_more_stands_at_home() {
    let dir = tempfile::tempdir().unwrap();
    let _home = lock(dir.path());
    let there = elsewhere(dir.path(), "there");
    let at = dir.path().display().to_string();
    for ask in [json!({"name": "Lock of the mill"}), json!({"do": "ends", "name": "Lock of the mill"}), json!({"do": "around", "id": "E2", "name": "Lock of the mill"}), json!({"do": "beside", "name": "Lock of the mill"})] {
        let told = use_brain(&there, ask);
        assert!(told.contains("1 more entry stands in “Lock of the mill”") && told.contains(&at) && !told.contains("Vance") && !told.contains(CODE), "{told}");
    }
    assert!(there.state.brain.path().is_none() && !found(&there).contains("Vance"));
    // Nothing goes into a brain that is not open, nor into another one.
    let told = refused(&there, json!({"name": "Lock of the mill", "text": "It sticks"}));
    assert!(told.contains("nothing was put down"), "{told}");
    refused(&there, json!({"do": "around", "id": "E3", "name": "Lock of the mill"}));
    // Asked for, all of it is there, but the code.
    let told = use_brain(&there, json!({"do": "around", "id": "E3", "name": "Lock of the mill", "all": true}));
    assert!(told.contains("Vance"), "{told}");
    let told = use_brain(&there, json!({"name": "Lock of the mill", "all": true}));
    assert!(told.contains("Vance") && !told.contains(CODE) && there.state.brain.path().is_some(), "{told}");
    assert!(tool::fields()["all"]["description"].as_str().unwrap().contains("when the person asked for that brain"));
}

#[test]
fn what_was_learned_is_known_by_its_source_or_trial_in_any_language() {
    let seen = vec![crate::evidence::Evidence::File { path: "fluss.txt".into(), sha256: "0".repeat(64) }];
    let entry = |kind: &str, state: &str, seen: &[crate::evidence::Evidence]| Entry { kind: kind.into(), state: state.into(), text: "t".into(), evidence: seen.to_vec(), ..Default::default() };
    for (kind, state, seen, goes) in [
        ("Ergebnis", "holds", &seen[..], true),
        ("観察", "", &seen[..], true),
        ("Versuch", "refuted", &seen[..0], true),
        ("results", "holds", &seen[..0], true),
        ("Ergebnis", "holds", &seen[..0], false),
        ("result", "", &seen[..0], false),
        ("idea", "open", &seen[..0], false),
        ("person", "holds", &seen[..], false),
        ("Customer wish", "refuted", &seen[..], false),
        ("goal", "holds", &seen[..], false),
    ] {
        assert_eq!(tool::learned(&entry(kind, state, seen)), goes, "{kind} {state}");
    }
}

/// What makes an entry doubtful may itself stay at home.
#[test]
fn what_is_doubtful_at_home_is_doubtful_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let home = context(dir.path());
    use_brain(&home, json!({"name": "Pump", "goal": "Mend it", "entries": [
        {"id": "a", "text": "Mr. Hale said it leaks", "kind": "person", "state": "refuted"},
        {"id": "b", "text": "The seal is worn", "kind": "result", "state": "holds", "links": ["rests on a"]}
    ]}));
    let there = elsewhere(dir.path(), "there");
    let told = use_brain(&there, json!({"do": "ends", "name": "Pump"}));
    assert!(told.contains("The seal is worn") && told.contains("rests on E1, refuted") && !told.contains("Hale"), "{told}");
}

/// Offered where the request is close, read and not taken over.
#[tokio::test]
async fn work_elsewhere_is_offered_to_a_request_close_to_it_and_to_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let _home = lock(dir.path());
    let there = elsewhere(dir.path(), "there");
    let ready = |ask: &str| crate::skill_list::ready(&there, ask, 200_000).all;
    let near = ready("I have to open the old lock at my mill without breaking it, how do I begin, and what do I need for it on Saturday?");
    assert!(near.contains("- Lock of the mill (what earlier work in another folder learned"), "{near}");
    assert!(!ready("Write the bill for the flour of the mill").contains("Lock of the mill"));
    let name = crate::skill_list::tool_named(&there, "Lock of the mill").unwrap();
    crate::skill_due::add(&there, name, "the lock".into());
    let told = crate::skill_due::hand_over(&there, &None, 200_000, &[]).await.unwrap();
    assert!(told.contains("Oil the lock") && !told.contains("Vance") && !told.contains(CODE), "{told}");
    assert!(there.state.brain.path().is_none(), "it is not this work's brain");
}

#[test]
fn a_brain_that_is_to_stay_is_found_nowhere_else() {
    let dir = tempfile::tempdir().unwrap();
    let home = lock(dir.path());
    use_brain(&home, json!({"do": "here"}));
    let there = elsewhere(dir.path(), "there");
    assert!(!use_brain(&there, json!({"do": "list"})).contains("Lock of the mill") && found(&there).is_empty() && tool::of_elsewhere(&there).is_empty());
    for ask in [json!({"name": "Lock of the mill"}), json!({"do": "everywhere", "name": "Lock of the mill"})] {
        refused(&there, ask);
    }
    assert!(use_brain(&home, json!({"do": "list"})).contains("stays in this folder"));
    use_brain(&home, json!({"do": "everywhere"}));
    assert!(found(&there).contains("Oil the lock"));
}

#[test]
fn a_request_is_close_to_a_goal_when_most_of_the_shorter_is_in_the_other() {
    let about = |name: &str, goal: &str| Brain { about: About { name: name.into(), goal: goal.into(), ..Default::default() }, ..Default::default() };
    let bell = about("Bell for the tower", "cast the bell for the tower");
    assert!(tool::near(&bell, "cast a second bell for the small tower, the mould is there already, and write down what the wax did"));
    assert!(!tool::near(&bell, "write a letter to the tower office that the bell tower tour is cancelled"));
    let engine = about("Chess engine", "Write a chess engine that beats level 1800");
    assert!(!tool::near(&engine, "write a letter to the car dealer, the engine is broken and the level of oil is low"));
}
