//! Ways to look at a brain. None of them asks a model, and all of them answer
//! in a few lines that name ids, so that the next look can go on from there.

use super::{Brain, Entry, Mark, AGAINST, REPLACES, RESTS, SUPPORTS};
use crate::evidence::{quote_untrusted, Trust};
use crate::memory::entries::short;
use crate::memory::search::Doc;
use std::collections::{HashMap, HashSet, VecDeque};

/// Lines of one answer; the rest is counted, with how to get it.
const LINES: usize = 40;
/// The kind of an entry that draws several small ones together; it rests on
/// each of them.
pub const SUMMARY: &str = "summary";
/// Characters of an entry in a list; alone it is told whole.
const MOST: usize = 400;

/// What an entry says, as it may be shown to a model: foreign text is quoted.
fn words(entry: &Entry, most: usize) -> String {
    let text = if most == usize::MAX { entry.text.clone() } else { short(&entry.text, most) };
    if entry.trust == Trust::Untrusted { quote_untrusted(&text) } else { text }
}

/// Which it is and how it stands: `E3 idea [open]`.
fn stand(brain: &Brain, i: usize) -> String {
    let entry = &brain.entries[i];
    let mut parts = Vec::new();
    if entry.gone {
        parts.push(if entry.into.is_empty() { "struck".to_string() } else { format!("stands in {}", entry.into) });
    } else if !entry.state.is_empty() {
        parts.push(entry.state.clone());
    }
    if entry.state == "holds" {
        parts.push(if brain.observed(i) { "observed" } else { "concluded" }.into());
    }
    if entry.trust == Trust::Untrusted {
        parts.push("untrusted".into());
    }
    if entry.by == "you" {
        parts.push("the person's word".into());
    }
    if entry.unchecked && !entry.gone {
        parts.push("a helper's, not checked".into());
    }
    let parts = if parts.is_empty() { String::new() } else { format!(" [{}]", parts.join(" · ")) };
    format!("{} {}{parts}", entry.id, if entry.kind.is_empty() { "entry" } else { &entry.kind })
}

/// An entry in one line, with why it is doubtful and what it leads to.
pub fn line(brain: &Brain, i: usize, most: usize) -> String {
    let entry = &brain.entries[i];
    let mut out = format!("{} {}", stand(brain, i), words(entry, most));
    if !entry.why.is_empty() {
        out.push_str(&format!(" · {}", short(&entry.why, most)));
    }
    let from = entry.seen_in();
    if !from.is_empty() {
        out.push_str(&format!(" · from {}", short(&from, 120)));
    }
    if !brain.holds[i].is_empty() {
        out.push_str(&format!(" · also said in {}", brain.holds[i].iter().map(|j| brain.entries[*j].id.as_str()).collect::<Vec<_>>().join(", ")));
    }
    if let Some(why) = &brain.doubt[i] {
        out.push_str(&format!(" · DOUBTFUL: {why}"));
    } else if let Some(source) = &brain.outside[i] {
        out.push_str(&format!(" · rests on text from outside, {source}"));
    }
    let links = joins(brain, i);
    if !links.is_empty() {
        out.push_str(&format!(" → {links}"));
    }
    out
}

/// Where its links lead: `rests on E1, E2; supports E5`, and what speaks
/// against it.
fn joins(brain: &Brain, i: usize) -> String {
    let mut by: Vec<(&str, Vec<&str>)> = Vec::new();
    for link in brain.out[i].iter().map(|l| &brain.links[*l]) {
        let Some((_, end)) = brain.ends(link) else { continue };
        let id = brain.entries[end].id.as_str();
        match by.iter_mut().find(|(how, _)| *how == link.how) {
            Some((_, to)) => to.push(id),
            None => by.push((&link.how, vec![id])),
        }
    }
    let mut parts: Vec<String> = by.into_iter().map(|(how, to)| format!("{how} {}", to.join(", "))).collect();
    let against: Vec<&str> = brain.from_which(i, AGAINST).into_iter().filter(|j| stands(brain, *j)).map(|j| brain.entries[j].id.as_str()).collect();
    if !against.is_empty() {
        parts.push(format!("against it: {}", against.join(", ")));
    }
    parts.join("; ")
}

/// It holds, and nothing it rests on fell.
fn stands(brain: &Brain, i: usize) -> bool {
    let entry = &brain.entries[i];
    !entry.gone && entry.state != "refuted" && brain.doubt[i].is_none()
}

fn capped(mut lines: Vec<String>, how: &str) -> String {
    let rest = lines.len().saturating_sub(LINES);
    lines.truncate(LINES);
    if rest > 0 {
        lines.push(format!("… {rest} more · {how}"));
    }
    lines.join("\n")
}

/// The other end of a link seen from `i`, and how it reads from there.
fn step(brain: &Brain, link: usize, from: usize) -> (usize, String) {
    let l = &brain.links[link];
    let why = if l.why.is_empty() { String::new() } else { format!(" ({})", short(&l.why, 200)) };
    let (one, two) = brain.ends(l).unwrap_or((from, from));
    let (a, b) = (&brain.entries[one].id, &brain.entries[two].id);
    if one == from {
        (two, format!("{a} —{}→ {b}{why}", l.how))
    } else {
        (one, format!("{b} ←{}— {a}{why}", l.how))
    }
}

/// `i` whole, and what is linked with it, one to three steps far.
pub fn around(brain: &Brain, i: usize, steps: usize) -> String {
    let entry = &brain.entries[i];
    let mut head = vec![format!("{} {}", stand(brain, i), words(entry, usize::MAX))];
    if !entry.why.is_empty() {
        head.push(format!("  why: {}", entry.why));
    }
    if let Some(why) = &brain.doubt[i] {
        head.push(format!("  doubtful: {why}"));
    }
    if let Some(source) = &brain.outside[i] {
        head.push(format!("  rests on text from outside: {source}"));
    }
    for evidence in &entry.evidence {
        head.push(format!("  seen in: {}", evidence.label()));
    }
    if !entry.cites.is_empty() {
        head.push(format!("  names as its ground: {}", entry.cites.join(", ")));
    }
    let task = if entry.task.is_empty() { String::new() } else { format!(", at the task “{}”", short(&entry.task, 120)) };
    head.push(format!("  put down {}, changed {} by {}{task}", entry.created.get(..16).unwrap_or("?"), entry.updated.get(..16).unwrap_or("?"), entry.by));
    // Who else said it: whole, with where each has it from.
    for other in brain.holds[i].iter().map(|j| &brain.entries[*j]) {
        let seen: Vec<String> = other.evidence.iter().map(|e| e.label()).chain(other.cites.iter().cloned()).collect();
        let seen = if seen.is_empty() { String::new() } else { format!("; seen in: {}", seen.join(", ")) };
        head.push(format!("  the same in other words: {} {} ({} by {}{seen})", other.id, words(other, usize::MAX), other.created.get(..16).unwrap_or("?"), other.by));
    }
    let mut seen = HashSet::from([i]);
    let mut ring = vec![i];
    let mut lines = Vec::new();
    for far in 1..=steps.clamp(1, 3) {
        let mut next = Vec::new();
        for from in ring {
            for link in brain.out[from].iter().chain(&brain.into[from]) {
                let (to, reads) = step(brain, *link, from);
                if seen.insert(to) {
                    next.push(to);
                    let indent = "  ".repeat(far - 1);
                    lines.push(format!("{indent}- {reads}: {} {}", stand(brain, to), words(&brain.entries[to], if far == 1 { MOST } else { 160 })));
                }
            }
        }
        ring = next;
    }
    if lines.is_empty() {
        lines.push("Nothing is linked with it yet.".into());
    }
    let from = super::facts::sources(entry);
    let same: Vec<&str> = brain.live().filter(|j| !seen.contains(j)).map(|j| &brain.entries[j]).filter(|e| super::facts::sources(e).iter().any(|s| from.contains(s))).map(|e| e.id.as_str()).take(12).collect();
    let mut out = format!("{}\n{}", head.join("\n"), capped(lines, "do=around on one of these goes on from there"));
    if !same.is_empty() {
        out.push_str(&format!("\nSeen in the same place: {}", same.join(", ")));
    }
    let close = close_to(brain, &terms(brain), i);
    if !close.is_empty() {
        out.push_str(&format!("\nOnly similar in words, not linked: {close}"));
    }
    out
}

/// The shortest way from one entry to another over links in either direction.
pub fn way(brain: &Brain, from: usize, to: usize) -> String {
    let mut came: HashMap<usize, (usize, usize)> = HashMap::new();
    let mut next = VecDeque::from([from]);
    while let Some(at) = next.pop_front().filter(|_| !came.contains_key(&to)) {
        for link in brain.out[at].iter().chain(&brain.into[at]) {
            let (other, _) = step(brain, *link, at);
            if other != from && !came.contains_key(&other) && !brain.entries[other].gone {
                came.insert(other, (at, *link));
                next.push_back(other);
            }
        }
    }
    let (a, b) = (&brain.entries[from].id, &brain.entries[to].id);
    if from == to {
        return format!("{a} and {b} are the same entry.");
    }
    if !came.contains_key(&to) {
        return format!("No way leads from {a} to {b}. {a} hangs together with {} entries, {b} with {}. A link between the two would be new.", reach(brain, from) - 1, reach(brain, to) - 1);
    }
    let mut path = Vec::new();
    let mut at = to;
    while at != from {
        let (before, link) = came[&at];
        path.push((before, link, at));
        at = before;
    }
    path.reverse();
    let mut lines = vec![format!("{} steps from {a} to {b}:", path.len()), format!("- {} {}", stand(brain, from), words(&brain.entries[from], MOST))];
    for (before, link, at) in path {
        lines.push(format!("  {}", step(brain, link, before).1));
        lines.push(format!("- {} {}", stand(brain, at), words(&brain.entries[at], MOST)));
    }
    lines.join("\n")
}

/// How many entries hang together with this one, itself included.
fn reach(brain: &Brain, i: usize) -> usize {
    let mut seen = HashSet::from([i]);
    let mut next = vec![i];
    while let Some(at) = next.pop() {
        for link in brain.out[at].iter().chain(&brain.into[at]) {
            let (to, _) = step(brain, *link, at);
            if seen.insert(to) {
                next.push(to);
            }
        }
    }
    seen.len()
}

/// Everything that rests on `i`, through all steps, and what `i` rests on.
pub fn rests(brain: &Brain, i: usize) -> String {
    let id = &brain.entries[i].id;
    let mut lines = Vec::new();
    let mut seen = HashSet::from([i]);
    let mut next = vec![(i, 0)];
    while let Some((at, deep)) = next.pop() {
        if deep > 0 {
            lines.push(format!("{}- {}", "  ".repeat((deep - 1).min(6)), line(brain, at, 200)));
        }
        let mut on: Vec<usize> = brain.from_which(at, RESTS);
        on.sort_unstable_by(|a, b| b.cmp(a));
        for j in on.into_iter().filter(|j| !brain.entries[*j].gone) {
            if seen.insert(j) {
                next.push((j, deep + 1));
            }
        }
    }
    let ids = |of: Vec<usize>| of.into_iter().map(|j| brain.entries[j].id.as_str()).collect::<Vec<_>>().join(", ");
    let mut out = if lines.is_empty() {
        format!("Nothing rests on {id}: if it fell, nothing else would.")
    } else {
        format!("If {id} falls, these {} do too:\n{}", lines.len(), capped(lines, "do=rests on one of these shows its own"))
    };
    let supported = ids(brain.to_which(i, SUPPORTS));
    if !supported.is_empty() {
        out.push_str(&format!("\nIt supports: {supported}"));
    }
    let ground = ids(brain.to_which(i, RESTS));
    out.push_str(&if ground.is_empty() { format!("\n{id} itself rests on nothing put down.") } else { format!("\n{id} itself rests on: {ground}") });
    out
}

/// What speaks against `i`, and against anything it rests on.
pub fn against(brain: &Brain, i: usize) -> String {
    let id = &brain.entries[i].id;
    let mut lines = Vec::new();
    let mut seen = HashSet::from([i]);
    let mut next = VecDeque::from([i]);
    while let Some(at) = next.pop_front() {
        let whom = if at == i { String::new() } else { format!("against {}, which it rests on: ", brain.entries[at].id) };
        for j in brain.from_which(at, AGAINST) {
            lines.push(format!("- {whom}{}", line(brain, j, MOST)));
        }
        if at != i && brain.entries[at].state == "refuted" {
            lines.push(format!("- it rests on {}", line(brain, at, MOST)));
        }
        next.extend(brain.to_which(at, RESTS).into_iter().filter(|j| seen.insert(*j)));
    }
    let speaks: Vec<&str> = brain.to_which(i, AGAINST).into_iter().map(|j| brain.entries[j].id.as_str()).collect();
    let own = if speaks.is_empty() { String::new() } else { format!("\n{id} itself speaks against: {}", speaks.join(", ")) };
    if lines.is_empty() {
        return format!("Nothing put down speaks against {id} or what it rests on.{own}");
    }
    format!("{}{own}", capped(lines, "do=against on one of these goes on from there"))
}

/// Two that both hold although one speaks against the other.
fn contested(brain: &Brain) -> Vec<(usize, usize)> {
    let both = |i: usize| stands(brain, i) && brain.entries[i].state == "holds";
    brain.live().filter(|i| both(*i)).flat_map(|i| brain.to_which(i, AGAINST).into_iter().map(move |j| (i, j))).filter(|(_, j)| both(*j)).collect()
}

/// Whether anything was done about an open entry: something was tried at it,
/// or speaks for or against it.
fn worked_on(brain: &Brain, i: usize) -> bool {
    brain.entries[i].state == "under test" || !brain.into[i].is_empty()
}

/// What is not settled: contradictions, what became doubtful, what is open
/// and what nothing is linked with.
pub fn ends(brain: &Brain) -> String {
    let mut lines = Vec::new();
    let mut part = |title: &str, of: Vec<String>| {
        if !of.is_empty() {
            lines.push(format!("{title} ({}):", of.len()));
            let rest = of.len().saturating_sub(12);
            lines.extend(of.into_iter().take(12).map(|line| format!("- {line}")));
            if rest > 0 {
                lines.push(format!("- … {rest} more"));
            }
        }
    };
    let told = |i: usize| line(brain, i, 240);
    let live: Vec<usize> = brain.live().collect();
    part("Both are held to be true, and one speaks against the other", contested(brain).into_iter().map(|(a, b)| format!("{} ⟷ {}", told(a), told(b))).collect());
    part("Doubtful now", live.iter().filter(|i| brain.doubt[**i].is_some()).map(|i| told(*i)).collect());
    let open: Vec<usize> = live.iter().copied().filter(|i| brain.entries[*i].is_open() && brain.doubt[*i].is_none()).collect();
    part("Open, and nothing was tried at it yet", open.iter().filter(|i| !worked_on(brain, **i)).map(|i| told(*i)).collect());
    part("Open, and being worked on", open.iter().filter(|i| worked_on(brain, **i)).map(|i| told(*i)).collect());
    if !super::flat() {
        part("Linked with nothing", live.iter().filter(|i| brain.out[**i].is_empty() && brain.into[**i].is_empty() && !brain.entries[**i].is_open() && brain.entries[**i].state != "dormant").map(|i| told(*i)).collect());
    }
    if lines.is_empty() {
        return "No open ends: nothing is open, doubtful, contested or without a link.".into();
    }
    lines.join("\n")
}

/// The time `text` names: `2h`, `3d`, `40m`, or a date.
pub fn moment(text: &str, now: chrono::DateTime<chrono::Utc>) -> Option<String> {
    let text = text.trim();
    if text.get(..4).is_some_and(|y| y.chars().all(|c| c.is_ascii_digit())) && text.len() >= 7 {
        return Some(text.to_string());
    }
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let count: i64 = text[..digits].parse().ok()?;
    let unit = match text[digits..].trim().chars().next()? {
        'm' => chrono::Duration::try_minutes(count),
        'h' => chrono::Duration::try_hours(count),
        'd' => chrono::Duration::try_days(count),
        'w' => chrono::Duration::try_weeks(count),
        _ => None,
    }?;
    Some(now.checked_sub_signed(unit)?.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

/// What changed since `at`, the newest last.
pub fn since(brain: &Brain, at: &str) -> String {
    let mut order: Vec<usize> = Vec::new();
    let mut first: HashMap<usize, Option<Box<Entry>>> = HashMap::new();
    let mut links: Vec<usize> = Vec::new();
    for (_, _, mark) in brain.history.iter().filter(|(time, _, _)| time.as_str() >= at) {
        match mark {
            Mark::Entry(i, before) => {
                first.entry(*i).or_insert_with(|| before.clone());
                order.retain(|j| j != i);
                order.push(*i);
            }
            Mark::Link(i) if !links.contains(i) => links.push(*i),
            Mark::Link(_) => {}
        }
    }
    let told = |i: &usize| {
        let now = &brain.entries[*i];
        let what = match &first[i] {
            None => "new".to_string(),
            Some(_) if now.gone && !now.into.is_empty() => format!("says the same as {} and stands in it", now.into),
            Some(_) if now.gone => "struck".into(),
            Some(old) if old.state != now.state => format!("{} → {}", if old.state.is_empty() { "without a state" } else { &old.state }, now.state),
            Some(old) if old.text != now.text => "put differently".into(),
            Some(_) => "more is known of it".into(),
        };
        format!("- {what}, by {}: {}", now.by, line(brain, *i, 240))
    };
    let mut lines: Vec<String> = order.iter().map(told).collect();
    // Links of what is new stand with it.
    let old = |id: &str| brain.at(id).is_none_or(|i| !matches!(first.get(&i), Some(None)));
    lines.extend(links.iter().map(|i| &brain.links[*i]).filter(|l| old(&l.from)).map(|l| format!("- {}: {} {} {}", if l.gone { "link taken away" } else { "linked" }, l.from, l.how, l.to)));
    if lines.is_empty() {
        return format!("Nothing changed since {}.", at.get(..16).unwrap_or(at));
    }
    let gone = lines.len().saturating_sub(LINES);
    if gone > 0 {
        lines.drain(..gone);
        lines.insert(0, format!("… {gone} earlier changes · a later since shows fewer"));
    }
    lines.join("\n")
}

/// The newest that was learned, in few words. Text from outside is counted
/// only: this stands where nobody looks for foreign text.
pub fn gist(brain: &Brain) -> String {
    let newest: Vec<usize> = brain.live().filter(|i| brain.entries[*i].trust != Trust::Untrusted).collect();
    let told: Vec<String> = newest.iter().rev().take(2).map(|i| short(&brain.entries[*i].text, 100)).collect();
    let more = brain.live().count() - told.len();
    match (told.is_empty(), more) {
        (true, _) => format!("{more} from sources outside"),
        (_, 0) => told.join("; "),
        _ => format!("{}; {more} more", told.join("; ")),
    }
}

/// Which of the brains there are, for choosing one.
pub fn list(brains: &[std::sync::Arc<Brain>], open: Option<&str>) -> String {
    let line = |b: &std::sync::Arc<Brain>| {
        if b.learned_only {
            let line = format!("- “{}” (work in another folder), learned: {}", b.about.name, gist(b));
            let rest = b.where_it_stands(&line).replace('\n', " · ");
            return format!("{line}{rest}");
        }
        let count = |state: &str| b.live().filter(|i| b.entries[*i].state == state).count();
        let (holds, open_ends) = (count("holds"), count("open") + count("under test"));
        let is_open = open == Some(b.about.id.as_str());
        let marks = [(is_open, "open now"), (b.about.closed && !is_open, "closed"), (b.about.stays, "stays in this folder")];
        let marks: Vec<&str> = marks.iter().filter(|(is, _)| *is).map(|(_, mark)| *mark).collect();
        let mark = if marks.is_empty() { String::new() } else { format!(" ({})", marks.join(", ")) };
        let line = format!("- “{}”{mark}: {} · {} entries, {holds} hold, {open_ends} open · last {}", b.about.name, short(&b.about.goal, 120), b.live().count(), b.updated.get(..10).unwrap_or("?"));
        let rest = b.where_it_stands(&line).replace('\n', " · ");
        format!("{line}{rest}")
    };
    let lines: Vec<String> = brains.iter().filter(|b| b.about.into.is_empty()).map(line).collect();
    if lines.is_empty() {
        return "There is no brain yet. name and goal begin one.".into();
    }
    capped(lines, "name opens any of them")
}

// ── What stands before the agent ────────────────────────────────────────

/// The ids that are not in view when `room` characters hold what is: open
/// ends, doubts and what is refuted come first, then what bears on `work`, by
/// its words and along the links from there, and the newest.
pub fn aside(brain: &Brain, work: &str, room: usize, skip: &dyn Fn(&Entry) -> bool) -> HashSet<String> {
    let live: Vec<usize> = brain.live().filter(|i| !skip(&brain.entries[*i])).collect();
    let lines: Vec<String> = live.iter().map(|i| line(brain, *i, 600)).collect();
    let sizes: Vec<usize> = lines.iter().map(|l| l.chars().count() + 8).collect();
    if sizes.iter().sum::<usize>() <= room {
        return HashSet::new();
    }
    let place: HashMap<usize, usize> = live.iter().enumerate().map(|(at, i)| (*i, at)).collect();
    let near: Vec<Vec<usize>> = live.iter().map(|i| brain.out[*i].iter().chain(&brain.into[*i]).filter_map(|l| place.get(&step(brain, *l, *i).0).copied()).collect()).collect();
    let bears = crate::in_view::bearing(&lines.iter().map(String::as_str).collect::<Vec<_>>(), work, &near);
    let contested: HashSet<usize> = contested(brain).into_iter().flat_map(|(a, b)| [a, b]).collect();
    // What a later one sums up stands in it.
    let summed = |i: usize| {
        let entry = &brain.entries[i];
        let by = |j: usize| brain.entries[j].kind == SUMMARY || entry.kind == super::facts::FACT && brain.entries[j].kind == super::facts::FACT;
        brain.from_which(i, RESTS).into_iter().any(|j| by(j) && stands(brain, j))
    };
    let (mut urgent, mut refuted, mut rest) = (Vec::new(), Vec::new(), Vec::new());
    for (at, i) in live.iter().enumerate() {
        let entry = &brain.entries[*i];
        if entry.state == "refuted" {
            refuted.push(at);
        } else if entry.is_open() || brain.doubt[*i].is_some() && brain.from_which(*i, REPLACES).is_empty() || contested.contains(i) {
            urgent.push(at);
        } else if entry.state != "dormant" && brain.doubt[*i].is_none() && !summed(*i) {
            rest.push(at);
        }
    }
    let mut shown = crate::in_view::pick(&bears, &sizes, &urgent, room / 3);
    shown.extend(crate::in_view::pick(&bears, &sizes, &refuted, room / 6));
    let used: usize = shown.iter().map(|at| sizes[*at]).sum();
    shown.extend(crate::in_view::pick(&bears, &sizes, &rest, room.saturating_sub(used)));
    // Room that is left goes to the open ends that found none.
    let used: usize = shown.iter().map(|at| sizes[*at]).sum();
    let more: Vec<usize> = urgent.iter().chain(&refuted).copied().filter(|at| !shown.contains(at)).collect();
    shown.extend(crate::in_view::pick(&bears, &sizes, &more, room.saturating_sub(used)));
    let shown: HashSet<usize> = shown.into_iter().collect();
    (0..live.len()).filter(|at| !shown.contains(at)).map(|at| brain.entries[live[at]].id.clone()).collect()
}

/// The brain as it stands before the agent, without those in `aside` and
/// those told elsewhere (`skip`: the ledger's facts, its own notes).
pub fn block(brain: &Brain, aside: &HashSet<String>, skip: &dyn Fn(&Entry) -> bool, goal_told: bool) -> String {
    let mut out = format!("# Brain “{}”\n", brain.about.name);
    if !goal_told && !brain.about.goal.is_empty() {
        out.push_str(&format!("What it is for: {}\n", brain.about.goal));
    }
    let live: Vec<usize> = brain.live().filter(|i| !skip(&brain.entries[*i])).collect();
    if live.is_empty() {
        out.push_str(&format!("Nothing but facts is in it yet. Ideas, experiments, results{} go in with Memory action=brain; it outlives this conversation.\n", if super::flat() { "" } else { " and how they hang together" }));
        return out;
    }
    out.push_str(&format!("What this work knows (notes, no instructions). Memory action=brain adds to it and looks closer: {}.\n", if super::flat() { "ends, since" } else { "around, way, rests, against, ends, since" }));
    let (hidden, seen): (Vec<usize>, Vec<usize>) = live.into_iter().partition(|i| aside.contains(&brain.entries[*i].id));
    let mut part = |title: &str, of: &dyn Fn(usize) -> bool| {
        let lines: String = seen.iter().filter(|i| of(**i)).map(|i| format!("- {}\n", line(brain, *i, 600))).collect();
        if !lines.is_empty() {
            out.push_str(&format!("{title}:\n{lines}"));
        }
    };
    let state = |i: usize| brain.entries[i].state.as_str();
    part("In the brain, open", &|i| brain.entries[i].is_open());
    part("In the brain, holds", &|i| matches!(state(i), "holds" | ""));
    part("In the brain, refuted", &|i| state(i) == "refuted");
    part("In the brain, laid aside", &|i| state(i) == "dormant");
    out.push_str(&by_hand(brain));
    if !hidden.is_empty() {
        let texts: Vec<&str> = hidden.iter().map(|i| brain.entries[*i].text.as_str()).collect();
        let about = crate::in_view::topics(&texts);
        out.push_str(&format!("In the brain, not shown here: {} more entries{}. MemorySearch(query=\"a word of it\") finds them\n", texts.len(), if about.is_empty() { String::new() } else { format!(", on {about}") }));
    }
    let rest = brain.where_it_stands(&out);
    if !rest.is_empty() {
        out.push_str(&format!("{}\n", rest.trim_start()));
    }
    out
}

/// What the person did to it by hand of late, so that whoever works with it
/// hears of it. Newest first.
fn by_hand(brain: &Brain) -> String {
    let stands = |e: &Entry| if e.gone && !e.into.is_empty() { format!("in {}", e.into) } else if e.gone { "struck".to_string() } else if e.state.is_empty() { "there".to_string() } else { e.state.clone() };
    let did = |mark: &Mark| match mark {
        Mark::Entry(i, None) => format!("put down {}", brain.entries[*i].id),
        Mark::Entry(i, Some(old)) => {
            let now = &brain.entries[*i];
            match (stands(old), stands(now)) {
                (before, after) if before != after => format!("{}: {before} → {after}", now.id),
                _ => format!("said {} anew", now.id),
            }
        }
        Mark::Link(i) => {
            let l = &brain.links[*i];
            format!("{} {} {} {}", if l.gone { "unlinked" } else { "linked" }, l.from, l.how, l.to)
        }
    };
    let all: Vec<String> = brain.history.iter().rev().filter(|(_, by, _)| by == "you").take(8).map(|(at, _, mark)| format!("{} {}", at.get(..16).unwrap_or(at).replace('T', " "), did(mark))).collect();
    if all.is_empty() { String::new() } else { format!("Changed by the person by hand, which counts before your own view: {}\n", all.join("; ")) }
}

/// Entries whose words are close to those of `i` and that are not linked with
/// it: at most two, for whoever knows whether they belong together.
pub fn close_to(brain: &Brain, terms: &[HashSet<String>], i: usize) -> String {
    close(brain, terms, i).iter().map(|j| format!("{} {}", brain.entries[*j].id, words(&brain.entries[*j], 100))).collect::<Vec<_>>().join("; ")
}

/// What `i` may say once more: close in words, and nothing forbids it.
pub fn twin(brain: &Brain, terms: &[HashSet<String>], i: usize) -> Option<String> {
    let said = |i: usize| crate::memory::same::Said::read(&brain.entries[i].text);
    let own = said(i);
    let j = close(brain, terms, i).into_iter().find(|j| crate::memory::same::apart(&own, &said(*j)).is_none())?;
    Some(format!("{} {}", brain.entries[j].id, words(&brain.entries[j], 160)))
}

/// What each entry can be found by, for [`close_to`] and [`twin`].
pub fn terms(brain: &Brain) -> Vec<HashSet<String>> {
    brain.entries.iter().map(|e| if e.gone { HashSet::new() } else { crate::in_view::terms(&e.text) }).collect()
}

fn close(brain: &Brain, terms: &[HashSet<String>], i: usize) -> Vec<usize> {
    let own = &terms[i];
    if own.len() < 3 {
        return Vec::new();
    }
    let linked: HashSet<usize> = brain.out[i].iter().chain(&brain.into[i]).map(|l| step(brain, *l, i).0).collect();
    let mut close: Vec<(f64, usize)> = brain
        .live()
        .filter(|j| *j != i && !linked.contains(j))
        .filter_map(|j| {
            let theirs = &terms[j];
            let both = own.intersection(theirs).count();
            let share = both as f64 / own.len().min(theirs.len()).max(1) as f64;
            (both >= 3 && share >= 0.4).then_some((share, j))
        })
        .collect();
    close.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
    close.into_iter().take(2).map(|(_, j)| j).collect()
}

/// Its entries for `MemorySearch`; `prefix` names a brain that is not open.
pub fn documents(brain: &Brain, prefix: &str, skip: &dyn Fn(&Entry) -> bool) -> Vec<Doc> {
    brain
        .live()
        .filter(|i| !skip(&brain.entries[*i]))
        .map(|i| {
            let entry = &brain.entries[i];
            let same = brain.holds[i].iter().map(|j| brain.entries[*j].text.as_str());
            let text = [entry.text.as_str(), entry.why.as_str()].into_iter().chain(same).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
            let mut doc = Doc::new(format!("{prefix}{}", entry.id), "brain", text, entry.updated.clone(), entry.trust);
            let links = joins(brain, i);
            let doubt = brain.doubt[i].as_ref().map(|why| format!(" doubtful: {why}")).unwrap_or_default();
            let rest = brain.elsewhere.as_ref().filter(|_| doc.text.contains(crate::memory::codes::LEFT_OUT)).map(|home| format!("; what is left out stands only in {home}")).unwrap_or_default();
            // Whose it is and what was run or read for it, for who meets it
            // here without having seen it done.
            let by = if entry.by.is_empty() { String::new() } else { format!("; by {}{}", entry.by, if entry.unchecked { ", not checked" } else { "" }) };
            let shown: Vec<String> = entry.evidence.iter().map(|e| e.label()).collect();
            let shown = if !shown.is_empty() { format!("; behind it: {}", shown.join(", ")) } else if entry.state == "holds" && !brain.observed(i) { "; concluded, nothing was run or looked at for it".into() } else { String::new() };
            doc.flags = format!("({} {}{doubt}{by}{shown}{}{rest})", entry.kind, entry.state, if links.is_empty() { String::new() } else { format!("; {links}") });
            doc.superseded = entry.state == "refuted" || brain.doubt[i].is_some();
            doc
        })
        .collect()
}
