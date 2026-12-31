// Tests that have never failed prove nothing: puts one fault after another
// into the program and expects the test that guards it to fail.
//   node scripts/faults.mjs crates|macos|program
// Works on the files themselves and puts them back: for GitHub's machines.
import { readFileSync, writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";

const ears = "crates/ears/src/", voice = "crates/voice/src/", watch = "crates/watch/src/", desk = "crates/desk/src/";
// Group, file, what stands there once, what is put there, package, test.
const faults = [
  ["crates", ears + "listening.rs", "std::mem::take(&mut state.unsure).into_iter()", "Vec::<(f64, f64)>::new().into_iter()", "meccha-ears", "what_did_not_come_is_not_silence"],
  ["crates", ears + "listening.rs", ".filter(|m| !edge(m))", ".filter(|m| !edge(m) || true)", "meccha-ears", "what_did_not_come_is_not_silence"],
  ["crates", ears + "listening.rs", "moments: &happened,", "moments: &[],", "meccha-ears", "who_follows_is_told_at_once"],
  ["crates", ears + "listening.rs", "Said { lines: std::mem::take(&mut state.lines),", "Said { lines: state.lines.clone(),", "meccha-ears", "who_follows_is_told_at_once"],
  ["crates", ears + "listening.rs", "asked || rests {", "asked || rests && over {", "meccha-ears", "words_are_waited_for"],
  ["crates", ears + "listening.rs", "ears.until_open(SOON);", "ears.until_open(SOON * 9_999);", "meccha-ears", "a_start_that_hangs_holds_nobody_and_begins_by_itself"],
  ["crates", ears + "listening.rs", "            state.never(String::new());\n", "", "meccha-ears", "a_start_that_hangs_is_ended_at_once_and_closed_when_it_comes"],
  ["crates", ears + "say.rs", "known(&b.silent, unsure).iter()", "known(&b.silent, &[]).iter()", "meccha-ears", "a_hole_in_the_sound_is_no_pause"],
  ["crates", ears + "say.rs", "lines.iter().any(|l| from < l.to + 0.3 && to > l.at - 0.3)", "lines.iter().any(|l| from < l.at && to < l.at && l.at < 0.0)", "meccha-ears", "each_sound_is_one_line_and_speech_is_none"],
  ["crates", voice + "live.rs", "if !halves && ", "if halves && ", "meccha-voice", "read_along_words_come_at_once_and_none_is_lost"],
  ["crates", voice + "live.rs", "self.took >= along.slow", "false", "meccha-voice", "a_slow_machine_shows_the_newest_word_at_once"],
  ["crates", ears + "listening.rs", "if wanted { NEWEST } else { PART }", "PART", "meccha-ears", "a_slow_machine_hears_the_newest_sound_and_says_how_late_words_come"],
  ["crates", voice + "live.rs", "end.saturating_sub(from) > along.near.0 &&", "end.saturating_sub(from) > usize::MAX / 2 &&", "meccha-voice", "read_along_words_come_at_once_and_none_is_lost"],
  ["crates", watch + "moments.rs", "const SAME: f32 = 0.93;", "const SAME: f32 = 1.5;", "meccha-watch", "a_sound_without_a_pitch_is_known_again_too"],
  ["crates", watch + "moments.rs", "(2.0 * part - 1.0) / (part + 1.0)", "part - 0.5", "meccha-watch", "beeps_are_told_with_their_pitch_and_known_again"],
  ["crates", watch + "moments.rs", "track.told |= ready;", "", "meccha-watch", "beeps_are_told_with_their_pitch_and_known_again"],
  ["crates", watch + "moments.rs", "const STANDS_OUT: f32 = 60.0;", "const STANDS_OUT: f32 = 6e6;", "meccha-watch", "a_beep_is_heard_through_other_sound_and_two_pitches_are_two"],
  ["crates", watch + "moments.rs", "l if l > 3.0 => Side::Left", "l if l > 3.0 => Side::Right", "meccha-watch", "louder_quieter_and_the_side_are_told_once"],
  ["crates", watch + "moments.rs", "by.abs() >= (3.0 * sways + 3.0).max(6.0)", "by.abs() >= 0.1", "meccha-watch", "silence_and_a_steady_noise_tell_nothing_more"],
  ["crates", desk + "moves.rs", "speed = Some(slope(&line));", "speed = Some((0.0, 0.0));", "meccha-desk", "what_moves_is_told_with_color_size_place_and_speed"],
  ["crates", desk + "moves.rs", "went >= STIRS && !whole &&", "went < 0.0 && !whole &&", "meccha-desk", "what_is_half_hidden_does_not_move"],
  ["crates", desk + "order.rs", "(n.all, n.count, n.track) = (std::mem::take(&mut o.all), ", "(n.all, n.count, n.track) = (Vec::new(), ", "meccha-desk", "the_next_order_goes_on_where_the_last_one_was"],
  ["crates", desk + "order.rs", "Some(name) => *count.met.entry(name).or_default() += 1,", "Some(_) => count.lost += 1,", "meccha-desk", "several_of_a_kind_are_followed_and_counted"],
  ["crates", desk + "order.rs", ".empty() && !past(o);", ".empty();", "meccha-desk", "what_fell_past_did_not_end_there"],
  ["crates", desk + "order.rs", "item.steps >= 3 {", "item.steps >= 1 {", "meccha-desk", "what_jumps_now_and_then_did_not_come"],
  ["crates", desk + "order.rs", "g.moved && o.seen == t", "g.moved && o.seen > t", "meccha-desk", "two_halves_are_one_thing"],
  ["crates", desk + "order.rs", "o.seen == t && whole &&", "o.seen == t &&", "meccha-desk", "a_thing_does_not_become_a_frame"],
  ["crates", desk + "moves.rs", "went >= STIRS || grow != 0.0 {", "went >= STIRS {", "meccha-desk", "what_comes_nearer_grows"],
  ["crates", desk + "order.rs", "i.grow > 0.05 ? 1 / i.grow :", "i.grow > 0.05 ? i.grow :", "meccha-desk", "what_grows_comes_nearer"],
  ["crates", desk + "order.rs", "self.cut || self.joined", "self.joined", "meccha-desk", "what_comes_out_from_behind_comes_no_nearer"],
  ["crates", desk + "order.rs", "o.size.join(true);", "", "meccha-desk", "two_that_touch_have_no_size_of_their_own"],
  ["crates", desk + "order.rs", "if w.named.iter().any(|n| n.must && n.seen.is_none()) {", "if false {", "meccha-desk", "the_code_waits_for_what_it_names"],
  ["crates", desk + "hands/play.rs", "nodes.iter().find(|n| ordinary(n) && n.rect.holds(dx, dy))", "nodes.iter().take(0).find(|n| ordinary(n) && n.rect.holds(dx, dy))", "meccha-desk", "a_button_that_comes_up_under_the_aim_is_not_pressed"],
  ["crates", desk + "hands/play.rs", "match aimed {", "match Ok::<_, String>((x, y)).or(aimed) {", "meccha-desk", "a_button_that_comes_up_under_the_aim_is_not_pressed"],
  ["crates", desk + "order.rs", "if matches!(age, Age::Strange) {", "if false {", "meccha-desk", "a_click_goes_only_to_what_it_aims_at"],
  ["crates", desk + "order.rs", "w.before.front().map(|b| &b.1)", "w.before.back().map(|b| &b.1)", "meccha-desk", "a_click_goes_only_to_what_it_aims_at"],
  ["crates", desk + "order.rs", "if (to <= 0) continue;", "", "meccha-desk", "who_reaches_me_first_and_when"],
  ["crates", desk + "order.rs", "What::Starts { .. } | What::Moves { .. })", "What::Moves { .. })", "meccha-desk", "a_sound_is_heard_once"],
  ["crates", desk + "order.rs", "const leave = b.reach + 6 + pace * every", "const leave = -b.reach", "meccha-desk", "the_good_is_met_and_the_bad_is_not"],
  ["crates", desk + "hands/play.rs", "            if keys.contains(&key) {\n", "            if keys.is_empty() {\n", "meccha-desk", "the_next_order_takes_over_without_a_gap"],
  ["crates", desk + "hands/play.rs", "p.order.hears(heard);", "p.order.hears(heard.map(|_| Vec::new()));", "meccha-desk", "a_sound_wakes_an_order"],
  ["crates", desk + "hands.rs", "if now != pic {", "if now != pic && false {", "meccha-desk", "what_moves_is_told_with_the_picture"],
  ["macos", ears + "mac.rs", "self.odd(now).map(|(from, why)|", "None::<(Instant, &'static str)>.map(|(from, why)|", "meccha-ears", "silence_is_believed_only_where_nothing_plays"],
  ["program", "src/tools/listen.rs", "json!(format!(\"{SOUND_OF}{}\", it.name)));", "json!(it.name.clone()));", "meccha", "sound_is_asked_for_apart_from_the_hands"],
  ["program", "src/tools/registry.rs", "before.now |= now;", "", "meccha", "what_is_worded_when_it_is_read_is_never_old"],
  ["program", "src/tools/listen.rs", "is_some_and(|t| t.lock().open)", "is_some_and(|t| t.lock().open && t.patience.is_zero())", "meccha", "the_agent_is_told_at_once_and_only_of_what_it_asked"],
  ["program", "src/tools/listen.rs", "!g.listening.waits() && g.teller", "g.teller", "meccha", "waiting_for_the_system_holds_no_turn_and_its_end_is_told"],
  ["program", "src/tools/listen.rs", "        one.listening.end();\n", "", "meccha", "waiting_for_the_system_holds_no_turn_and_its_end_is_told"],
  ["program", "src/tools/listen.rs", "t.since.elapsed() > self.patience", "t.since.elapsed() < Duration::ZERO", "meccha", "a_turn_does_not_wait_for_ever"],
  ["program", "src/tools/listen.rs", "if bare.len() < text.len() {", "if bare.len() > text.len() {", "meccha", "what_is_waited_for_has_names_and_all_else_is_words"],
  ["crates", watch + "along.rs", "self.again = true;", "", "meccha-watch", "who_was_not_sure_looks_again_at_once"],
  ["program", "src/tools/watch/along.rs", "Instant::now() > until || !it.picture_is_same(&job.mark)", "Instant::now() > until", "meccha", "a_remark_about_what_is_gone_is_not_made"],
  ["program", "src/tools/watch/along.rs", "if !answers && it.is_overtaken(job) {", "if false {", "meccha", "what_has_been_overtaken_is_not_said"],
  ["program", "src/tools/watch/along.rs", "came.is_none_or(|at| at < job.turn.from)", "came.is_none_or(|_| true)", "meccha", "a_remark_does_not_tell_what_is_waited_for"],
  ["program", "src/tools/watch/along.rs", " && is_spoken(it, by, &say).await == Some(true)).then_some(say)", ").then_some(say)", "meccha", "only_words_to_the_person_are_said_to_them"],
  ["program", "src/tools/watch/along.rs", "Some(first) => self.on.contains_key(first),", "Some(_) => true,", "meccha", "only_what_can_have_happened_is_asked"],
  ["program", "src/tools/watch/along.rs", "if !first && (sent ||", "if lane == Lane::Company && (sent ||", "meccha", "a_wave_is_answered_at_a_server_that_is_full"],
  ["program", "src/tools/watch/along.rs", "self.stop.store(true, Ordering::SeqCst);", "", "meccha", "a_wave_is_answered_in_time_and_once"],
  ["program", "src/tools/watch/along.rs", "into_iter().find(|one| one.id == id)", "into_iter().next()", "meccha", "one_of_two_is_ended_alone"],
  ["program", "src/tools/watch/along.rs", "    it.has_fewer(1, until);\n", "", "meccha", "the_last_moment_of_a_film_is_not_lost"],
  ["program", "src/tools/watch/along.rs", "        drop(wish);\n        self.shut();\n", "        drop(wish);\n        self.end();\n", "meccha", "an_end_is_told_before_nobody_waits_for_it"],
  ["program", "src/rules.rs", "            self.said.lock().unwrap().push(text.to_string());\n            self.take_up(text);", "            self.take_up(text);", "meccha", "the_camera_opens_only_for_the_persons_own_word_or_hand"],
  ["program", "src/tools/watch/along.rs", "if !self.camera {", "if true {", "meccha", "the_camera_opens_only_for_the_persons_own_word_or_hand"],
  ["program", "src/tools/watch/along.rs", "camera::may_keep(ctx).await?;", "", "meccha", "a_picture_of_the_camera_is_saved_when_the_person_says_so"],
  ["program", "src/tools/watch/camera.rs", "along::read_one(&answer).0 == Some(Plain::Yes)", "true", "meccha", "the_camera_opens_only_for_the_persons_own_word_or_hand"],
];

const group = process.argv[2];
const mine = faults.filter((f) => f[0] === group);
if (!mine.length) throw new Error("say which: crates, macos or program");
const test = (names, pack) => {
  const run = spawnSync("cargo", ["test", "--locked", "-p", pack, "--lib", "--", ...names], { encoding: "utf8", maxBuffer: 1 << 28 });
  const said = run.stdout + run.stderr;
  // A fault that does not compile is no fault that a test found.
  return { ran: /test result: (ok|FAILED)\. (\d+) passed; (\d+) failed/.exec(said), said };
};
let wrong = 0;
// A test that fails without a fault finds none.
for (const pack of new Set(mine.map((f) => f[4]))) {
  const { ran, said } = test([...new Set(mine.filter((f) => f[4] === pack).map((f) => f[5]))], pack);
  if (ran?.[1] === "ok" && ran[2] !== "0") continue;
  wrong++;
  console.log(`WRONG: these tests of ${pack} fail as the code stands\n${said.slice(-2500)}`);
}
for (const [, file, stands, put, pack, name] of mine) {
  const whole = readFileSync(file, "utf8");
  const places = whole.split(stands).length - 1;
  if (places !== 1) {
    console.log(`WRONG: "${stands}" stands ${places} times in ${file}`);
    wrong++;
    continue;
  }
  writeFileSync(file, whole.replace(stands, () => put));
  const { ran, said } = test([name], pack);
  writeFileSync(file, whole);
  if (ran?.[3] === "1") console.log(`found: ${name}: "${stands}" -> "${put}"`);
  else {
    wrong++;
    console.log(`NOT FOUND by ${name}: "${stands}" -> "${put}"\n${said.slice(-2500)}`);
  }
}
console.log(wrong ? `${wrong} things are wrong` : `all ${mine.length} faults were found`);
process.exit(wrong ? 1 : 0);
