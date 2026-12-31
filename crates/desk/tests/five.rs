//! Whether `play` can do games, or one game: five that ask different things of
//! the hands, played by a stand-in for a model that thinks five seconds before
//! every turn. Its orders are what the help of `play` leads to; it never looks
//! into a game. The last one waits for its player: there it gives no order,
//! but looks, judges and acts.

mod common;

use common::*;
use meccha_desk::hands::{heard, listens};
use meccha_desk::{Picture, Rect};
use meccha_ears::{Listening, Options, Step, Target};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

const THINKS: Duration = Duration::from_secs(5);
const TITLE: &str = "Desk five";

struct Kind {
    name: &'static str,
    /// What the numbers of its score are.
    says: &'static str,
    /// The order, but for the window and the start.
    order: fn() -> Value,
    good: fn(&[f64]) -> bool,
}

static KINDS: [Kind; 4] = [
    Kind {
        name: "rings",
        says: "through, missed, into red",
        order: || {
            json!({"order": "fall through the rings, keep clear of the red discs", "keys": "left right up down",
            "see": {"me": "teal", "ring*": "orange", "disc*": "red"},
            "code": "const n = first([...ring, ...disc]);
if (n && n.name === 'disc') { away(me, n, 'left', 'right'); away(me, n, 'up', 'down'); }
else { follow(me, n, 'left', 'right'); follow(me, n, 'up', 'down'); }"})
        },
        good: |s| s[0] >= 0.85 * (s[0] + s[1]) && s[2] <= 1.0,
    },
    Kind {
        name: "jump",
        says: "jumped, run into",
        order: || {
            json!({"order": "jump over each block", "keys": "space", "see": {"me": "teal", "block*": "orange"},
            "code": "const b = first(block, me); if (b && b.in < 0.1) press('space');"})
        },
        good: |s| s[0] >= 32.0,
    },
    Kind {
        name: "aim",
        says: "hit, missed, blue hit, clicks beside",
        order: || {
            json!({"order": "click each orange disc, never a blue one", "clicks": true, "see": {"disc*": "orange"},
            "code": "const d = disc[0]; if (d && d.id !== state.last) { click(d); state.last = d.id; }"})
        },
        good: |s| s[0] >= 0.9 * (s[0] + s[1]) && s[2] == 0.0 && s[3] <= 3.0,
    },
    Kind {
        name: "ears",
        says: "right, wrong, too late, ms from the beep to the key, at worst",
        order: || {
            json!({"order": "press the arrow of the side the beep comes from", "keys": "left right", "see": {},
            "code": "if (heard('left')) press('left'); if (heard('right')) press('right');"})
        },
        good: |s| s[0] >= 18.0 && s[3] < 250.0,
    },
];

/// The numbers of the title: of the window that is there now, not of one that
/// closed, which the answer tells of too.
fn score() -> Option<Vec<f64>> {
    let text = call("judge", json!({"action": "state", "window": TITLE})).text;
    let mut title = text.lines().rfind(|l| l.starts_with("Controls of ") && l.contains(TITLE))?.to_string();
    // A long one is cut there.
    if title.contains(" characters)") {
        title = meccha_desk::open(&backend()).ok()?.windows().ok()?.into_iter().find(|w| w.title.contains(TITLE))?.title;
    }
    let score: Vec<f64> = title.split(" over ").nth(1)?.split_whitespace().map_while(|n| n.trim_end_matches(|c: char| !c.is_ascii_digit()).parse().ok()).collect();
    (!score.is_empty()).then_some(score)
}

/// Where the game is in the picture: what a model sees at once. Its ground is
/// one color, and the frame and the words around it are another.
fn field(p: &Picture) -> Option<Value> {
    let is = |q: &[u8]| q.iter().zip([0x11u8, 0x22, 0x33]).all(|(a, b)| a.abs_diff(b) < 2);
    let (w, h) = (p.w as usize, p.h as usize);
    let ends = |all: Vec<usize>| Some((*all.first()?, *all.last()? - *all.first()? + 1));
    let (x, wide) = ends((0..w).filter(|x| (0..h).filter(|y| is(&p.rgb[(y * w + x) * 3..][..3])).count() > 100).collect())?;
    let (y, high) = ends((0..h).filter(|y| (0..w).filter(|x| is(&p.rgb[(y * w + x) * 3..][..3])).count() > 100).collect())?;
    Some(json!([x, y, wide, high]))
}

/// The score, once the game is over.
type Over = Box<dyn Fn() -> Option<Vec<f64>>>;

/// Give the order before the game begins, let it begin the game, and look
/// after it every turn.
fn plays(kind: &Kind, over: &Over) -> Result<Vec<f64>, String> {
    let seen = call("model", json!({"action": "screenshot", "window": TITLE}));
    let place = seen.shown.picture.as_ref().and_then(field).ok_or("the game is not in the picture")?;
    let order = || {
        let mut o = (kind.order)();
        (o["action"], o["window"], o["region"]) = (json!("play"), json!(TITLE), place.clone());
        o
    };
    std::thread::sleep(THINKS);
    let mut first = order();
    first["start"] = json!("space");
    let r = call("model", first);
    if r.error {
        return Err(format!("the order was not taken: {}", r.text.lines().next().unwrap_or("")));
    }
    let end = Instant::now() + Duration::from_secs(150);
    while Instant::now() < end {
        std::thread::sleep(THINKS);
        let r = call("model", json!({"action": "play"}));
        if let Some(score) = over() {
            return Ok(score);
        }
        if r.error || r.text.contains(" ended after ") {
            std::thread::sleep(THINKS);
            call("model", order());
        }
    }
    Err("the game does not end".into())
}

/// The tiles as they lie, 0 for the gap: what a model reads in the picture.
fn tiles(p: &Picture) -> Option<Vec<u8>> {
    const COLORS: [[u8; 3]; 8] = [[160, 48, 48], [160, 112, 32], [96, 160, 32], [32, 160, 96], [32, 128, 160], [48, 64, 160], [112, 48, 160], [160, 48, 128]];
    let mut spots = Vec::new();
    for (n, c) in COLORS.iter().enumerate() {
        let is = |q: &[u8]| q.iter().zip(c).all(|(a, b)| a.abs_diff(*b) < 14);
        let all: Vec<(i32, i32)> = p.rgb.chunks_exact(3).enumerate().filter(|(_, q)| is(q)).map(|(i, _)| ((i % p.w as usize) as i32, (i / p.w as usize) as i32)).collect();
        if all.len() < 2_000 {
            return None;
        }
        let mid = |v: Vec<i32>| (v.iter().min().unwrap() + v.iter().max().unwrap()) / 2;
        spots.push((n as u8 + 1, mid(all.iter().map(|a| a.0).collect()), mid(all.iter().map(|a| a.1).collect())));
    }
    // Eight of nine: every column and every row has one at least.
    let (left, right) = (spots.iter().map(|s| s.1).min()?, spots.iter().map(|s| s.1).max()?);
    let (top, bottom) = (spots.iter().map(|s| s.2).min()?, spots.iter().map(|s| s.2).max()?);
    let nth = |v: i32, a: i32, b: i32| ((v - a) as f64 * 2.0 / (b - a).max(1) as f64).round() as usize;
    let mut out = vec![0; 9];
    for (n, x, y) in spots {
        out[nth(y, top, bottom) * 3 + nth(x, left, right)] = n;
    }
    Some(out)
}

/// The shortest way to the end, as keys.
fn solved_by(from: &[u8]) -> Option<Vec<&'static str>> {
    let goal: Vec<u8> = vec![1, 2, 3, 4, 5, 6, 7, 8, 0];
    let mut came: HashMap<Vec<u8>, Option<(Vec<u8>, &'static str)>> = HashMap::from([(from.to_vec(), None)]);
    let mut next = VecDeque::from([from.to_vec()]);
    while let Some(at) = next.pop_front() {
        if at == goal {
            let (mut way, mut here) = (Vec::new(), at);
            while let Some(Some((before, key))) = came.get(&here) {
                way.push(*key);
                here = before.clone();
            }
            way.reverse();
            return Some(way);
        }
        let gap = at.iter().position(|n| *n == 0)? as i32;
        for (key, dx, dy) in [("left", 1, 0), ("right", -1, 0), ("up", 0, 1), ("down", 0, -1)] {
            let (x, y) = (gap % 3 + dx, gap / 3 + dy);
            if !(0..3).contains(&x) || !(0..3).contains(&y) {
                continue;
            }
            let mut then = at.clone();
            then.swap(gap as usize, (y * 3 + x) as usize);
            if !came.contains_key(&then) {
                came.insert(then.clone(), Some((at.clone(), key)));
                next.push_back(then);
            }
        }
    }
    None
}

/// No order here: look, judge, act, three keys at a time.
fn thinks(over: &Over) -> Result<Vec<f64>, String> {
    let mut r = call("model", json!({"action": "key", "keys": "space", "window": TITLE}));
    let (mut turns, mut looks) = (0, 0);
    while turns < 20 {
        std::thread::sleep(THINKS);
        if let Some(score) = over() {
            println!("{turns} turns; {looks} times the answer to an act had no picture");
            return Ok(score);
        }
        if r.shown.picture.as_ref().and_then(tiles).is_none() {
            looks += 1;
            r = call("model", json!({"action": "screenshot", "window": TITLE}));
        }
        let at = r.shown.picture.as_ref().and_then(tiles).ok_or("the tiles are not in the picture")?;
        let way = solved_by(&at).ok_or("read wrongly: there is no way from there")?;
        println!("{at:?}: {} moves to go", way.len());
        r = call("model", json!({"action": "key", "keys": way[..way.len().min(3)].join(" "), "window": TITLE}));
        if r.error {
            return Err(r.text);
        }
        turns += 1;
    }
    Err("not solved in 20 turns".into())
}

/// Meccha listens to what this machine plays, as `listen` does, and an order
/// hears it. No microphone, and only on a machine nobody works on.
fn listen() -> Result<Listening, String> {
    let options = Options { words: false, keep: None, scratch: std::env::temp_dir() };
    let ears = Listening::start(Target::Everything, options, Box::new(|| unreachable!()))?;
    if !ears.until_open(Duration::from_secs(60)) {
        return Err("the sound does not open".into());
    }
    ears.follow(Some(Arc::new(|step: &Step| {
        for m in step.moments {
            println!("    heard {:?}, {:.0} ms after it was played", m.what, (step.at - m.at) * 1_000.0 + step.taken.elapsed().as_secs_f64() * 1_000.0);
            let ago = Duration::from_secs_f64((step.at - m.at).clamp(0.0, 60.0));
            heard("model", &m.what, step.taken.checked_sub(ago).unwrap_or(step.taken));
        }
    })));
    listens("model", true);
    Ok(ears)
}

/// Every kind in turn; what failed is told together at the end.
fn all(place: &str, open: &dyn Fn(&str) -> (Option<App>, Over)) {
    let only = std::env::var("MECCHA_DESK_KIND").ok();
    let (mut rows, mut bad) = (Vec::new(), 0);
    let slide = Kind { name: "slide", says: "moves, solved", order: || Value::Null, good: |s| s[0] <= 40.0 };
    for kind in KINDS.iter().chain([&slide]).filter(|k| only.as_ref().is_none_or(|o| o == k.name)) {
        println!("\n=================== {} {place}", kind.name);
        let ears = (kind.name == "ears").then(listen);
        if let Some(Err(e)) = &ears {
            println!("nothing is heard here: {e}");
        }
        let (app, over) = open(kind.name);
        let r = call("model", json!({"action": "wait", "window": TITLE, "seconds": 60}));
        std::thread::sleep(Duration::from_millis(800));
        let got = if r.error {
            Err(r.text)
        } else if kind.name == "slide" {
            thinks(&over)
        } else {
            plays(kind, &over)
        };
        call("model", json!({"action": "play", "stop": true}));
        call("model", json!({"action": "window", "window": TITLE, "do": "close"}));
        drop(app);
        drop(ears);
        listens("model", false);
        std::thread::sleep(Duration::from_secs(2));
        let ok = got.as_ref().is_ok_and(|s| (kind.good)(s));
        bad += usize::from(!ok);
        let score = match got {
            Ok(s) => format!("{} ({})", s.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", "), kind.says),
            Err(e) => e,
        };
        rows.push(format!("FIVE {:<5} {place}, {}: {} {score}", kind.name, std::env::consts::OS, if ok { "good," } else { "NOT GOOD," }));
    }
    println!("\n{} s of thought a turn\n{}", THINKS.as_secs(), rows.join("\n"));
    assert_eq!(bad, 0, "of the kinds {place}");
}

#[cfg(target_os = "linux")]
#[test]
fn five_kinds_in_a_window() {
    if !asked() {
        return;
    }
    all("in a window", &|kind| {
        let out = std::env::temp_dir().join(format!("desk-five-{kind}-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let app = run("python3", &[file("five.py"), kind.into(), out.to_string_lossy().into_owned()]);
        (app, Box::new(move || serde_json::from_str(&std::fs::read_to_string(&out).ok()?).ok()))
    });
}

/// The same games by how large things look and by `first`, in turn: whether a
/// difference is more than chance, and what happened at each miss.
#[cfg(target_os = "linux")]
#[test]
fn the_rings_five_times_in_turn() {
    if !asked() || std::env::var_os("MECCHA_DESK_TURNS").is_none() {
        return;
    }
    const BY_SIZE: &str = "const near = (l) => [...l].sort((a, b) => b.w - a.w)[0], r = near(ring), d = near(disc), n = d && (!r || d.w > r.w) ? d : r;
if (n && n.name === 'disc') { away(me, n, 'left', 'right'); away(me, n, 'up', 'down'); }
else { follow(me, n, 'left', 'right'); follow(me, n, 'up', 'down'); }";
    const TOLD: &str = "\nconst it = n ? n.name + n.id : 'none'; if (it !== state.it || t - state.at > 0.4) { state.it = it; state.at = t; log('goes by', it, n ? `${Math.round(n.x - me.x)},${Math.round(n.y - me.y)} ${n.w}x${n.h} grow ${n.grow}` : '', '| rings', ring.map((r) => `${r.id}:${Math.round(r.x - me.x)},${Math.round(r.y - me.y)} ${r.w}x${r.h}`).join(' ')); }";
    let first = (KINDS[0].order)()["code"].as_str().unwrap().to_string();
    let mut sums = [[0.0; 3]; 2];
    for seed in 1..=5 {
        for (which, code) in [BY_SIZE, first.as_str()].into_iter().enumerate() {
            let out = std::env::temp_dir().join(format!("desk-turns-{seed}-{which}-{}.json", std::process::id()));
            let app = run("python3", &[file("five.py"), "rings".into(), out.to_string_lossy().into_owned(), seed.to_string()]);
            call("model", json!({"action": "wait", "window": TITLE, "seconds": 60}));
            std::thread::sleep(Duration::from_millis(800));
            let place = call("model", json!({"action": "screenshot", "window": TITLE})).shown.picture.as_ref().and_then(field);
            let mut o = (KINDS[0].order)();
            (o["action"], o["window"], o["region"], o["start"], o["code"]) = (json!("play"), json!(TITLE), place.into(), json!("space"), json!(format!("{code}{TOLD}")));
            let (mut r, end, mut log) = (call("model", o), Instant::now() + Duration::from_secs(90), Vec::new());
            let score = loop {
                log.extend(r.text.lines().filter(|l| l.contains(" goes by ")).map(|l| l.trim().to_string()));
                let score = std::fs::read_to_string(&out).ok().and_then(|s| serde_json::from_str::<Vec<f64>>(&s).ok());
                if score.is_some() || Instant::now() > end {
                    break score;
                }
                r = call("model", json!({"action": "play", "look": 1}));
            };
            call("model", json!({"action": "play", "stop": true}));
            drop(app);
            let name = ["by size", "by first"][which];
            println!("TURN game {seed} {name}: {score:?} (through, missed, into red)");
            score.iter().for_each(|s| (0..3).for_each(|i| sums[which][i] += s[i]));
            let missed = std::fs::read_to_string(out.with_extension("json.missed")).unwrap_or_default();
            for m in serde_json::from_str::<Vec<Value>>(&missed).unwrap_or_default() {
                let at = m["at"].as_f64().unwrap_or(0.0);
                println!("TURN   missed {m}");
                let near = |l: &&String| l.split(' ').next().and_then(|t| t.parse::<f64>().ok()).is_some_and(|t| t > at - 2.0 && t < at + 0.1);
                log.iter().filter(near).for_each(|l| println!("TURN     {l}"));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    println!("TURN all, through, missed, into red: by size {:?}, by first {:?}", sums[0], sums[1]);
    assert!(sums[1][0] > 0.0 && sums[1][2] == 0.0, "into red");
}

/// Milliseconds as the page counts them, for a day and some more.
fn clock() -> f64 {
    (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64() * 1e3) % 1e8
}

/// Somebody who only looks, all the while: from when on a picture of the
/// screen could show each button. A page counts it as there from the moment
/// it has asked for it to be drawn; a slow browser draws it much later.
struct Looks {
    stop: Arc<std::sync::atomic::AtomicBool>,
    hand: Option<std::thread::JoinHandle<Shown>>,
}

/// When buttons came up, by their look, and how long it was from picture to
/// picture, at worst.
type Shown = ([Vec<f64>; 2], f64);

impl Looks {
    fn at(area: Rect) -> Looks {
        use std::sync::atomic::Ordering;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ends = stop.clone();
        let hand = std::thread::spawn(move || {
            let mut desk = meccha_desk::open(&backend()).unwrap();
            let (mut came, mut there, mut last, mut worst) = ([Vec::new(), Vec::new()], [false; 2], None::<f64>, 0f64);
            while !ends.load(Ordering::Relaxed) {
                let Ok(p) = desk.capture(area) else { continue };
                let now = clock();
                worst = worst.max(last.map_or(0.0, |l| now - l));
                last = Some(now);
                let count = |c: [u8; 3]| p.rgb.chunks_exact(3).filter(|q| q.iter().zip(c).all(|(a, b)| a.abs_diff(b) < 10)).count();
                // Half of the grey one; more than the disc has.
                for (i, is) in [count([0x66; 3]) > 900, count([0xff, 0x8c, 0x1a]) > 1_150].into_iter().enumerate() {
                    if is && !there[i] {
                        came[i].push(now);
                    }
                    there[i] = is;
                }
                std::thread::sleep(Duration::from_millis(8));
            }
            (came, worst)
        });
        Looks { stop, hand: Some(hand) }
    }

    fn ends(&mut self) -> Option<Shown> {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.hand.take()?.join().ok()
    }
}

impl Drop for Looks {
    fn drop(&mut self) {
        self.ends();
    }
}

/// A real button comes up over each of a hundred discs about when it is
/// clicked. Of those that show what they are, none that could be seen for more
/// than two frames may be pressed.
#[test]
fn a_button_under_the_aim_in_a_browser() {
    if !asked() {
        return;
    }
    let Some((program, args)) = browser("five.html?cover") else { return };
    let args: Vec<String> = args.into_iter().map(|a| if a.starts_with("--user-data-dir=") { a + "cover" } else { a }).collect();
    let app = if cfg!(target_os = "linux") {
        call("model", json!({"action": "open", "name": program, "args": args}));
        None
    } else {
        run(&program, &args)
    };
    let r = call("model", json!({"action": "wait", "window": TITLE, "seconds": 60}));
    assert!(!r.error, "{}", r.text);
    std::thread::sleep(Duration::from_millis(1_500));
    let place = call("model", json!({"action": "screenshot", "window": TITLE})).shown.picture.as_ref().and_then(field);
    let mut looks = {
        let mut desk = meccha_desk::open(&backend()).unwrap();
        let w = window(desk.as_mut(), TITLE).rect;
        let n: Vec<i32> = place.as_ref().expect("the game is in the picture").as_array().unwrap().iter().map(|n| n.as_i64().unwrap() as i32).collect();
        Looks::at(Rect::new(w.x + n[0], w.y + n[1], n[2], n[3]))
    };
    // It takes a third of a second before it clicks: the thing itself, or, one
    // time in two, the place where it was.
    let mut o = json!({"action": "play", "window": TITLE, "region": place, "order": "click each orange disc", "clicks": true, "see": {"disc*": "orange"}, "look": 0.2, "seconds": 60,
        "code": "const d = disc[0]; if (d && (!state.x || Math.hypot(d.x - state.x, d.y - state.y) > 30)) { state.x = d.x; state.y = d.y; state.at = t; state.n = (state.n ?? 0) + 1; }
if (state.at && t - state.at > 0.33) { state.at = 0; if (state.n % 2) click(state.x, state.y); else if (d) click(d); }"});
    o["start"] = json!("space");
    let mut r = call("model", o.clone());
    o.as_object_mut().unwrap().remove("start");
    let (end, mut ended, mut back, mut speed) = (Instant::now() + Duration::from_secs(150), 0, 0.0, [String::new(), String::new()]);
    let score = loop {
        for (i, begins) in ["Speed: ", "Before each click"].into_iter().enumerate() {
            if let Some(l) = r.text.lines().find(|l| l.starts_with(begins)) {
                speed[i] = l.to_string();
            }
        }
        back += r.text.split("picture ").filter_map(|l| l.split_once(" clicks were not made")?.0.rsplit(' ').next()?.parse::<f64>().ok()).sum::<f64>();
        ended += usize::from(r.text.contains("would have pressed"));
        if let Some(score) = score() {
            break score;
        }
        assert!(Instant::now() < end, "the game does not end: {}", r.text);
        // The agent would look at the button; here the game goes on.
        r = call("model", if r.error || r.text.contains(" ended after ") { o.clone() } else { json!({"action": "play", "look": 0.5}) });
    };
    call("model", json!({"action": "window", "window": TITLE, "do": "close"}));
    drop(app);
    let (came, worst) = looks.ends().expect("somebody looked all the while");
    let said: Vec<Vec<(f64, f64)>> = score[2..].split(|n| *n < 0.0).skip(1).map(|s| s.chunks_exact(3).map(|n| (n[0], n[1])).collect()).collect();
    // How long each had been in the pictures; none: it was in none before.
    let seen = |i: usize| -> Vec<Option<f64>> {
        said[i].iter().map(|(age, at)| came[i].iter().rev().find(|c| *c <= at).map(|c| at - c).filter(|ms| *ms <= age + 50.0)).collect()
    };
    let (seen, ages) = ([seen(0), seen(1)], said.iter().map(|s| s.iter().map(|n| n.0).collect::<Vec<_>>()).collect::<Vec<_>>());
    println!("SHOWN {}: grey {} times, larger {} times, one picture after the other {worst:.0} ms at worst; the pressed ones had been in the pictures for: grey {:?}, larger {:?}; the page said {:?}", std::env::consts::OS, came[0].len(), came[1].len(), seen[0], seen[1], &score[2..]);
    println!("COVER {}: {} discs hit, {} not clicked. Buttons pressed, by the ms each had been there: grey {:?}, larger in the same color {:?}, just like the disc {:?}. {back} clicks held back by the picture, {ended} by the controls. {} {}", std::env::consts::OS, score[0], score[1], ages[0], ages[1], ages[2], speed[0], speed[1]);
    // It clicks a third of a second after it saw the disc, and the button comes
    // 200 to 450 ms after the disc: about one disc in four can be hit.
    assert!(score[0] >= 12.0, "too little happened");
    assert!(came[0].len() > 10 && came[1].len() > 10, "nobody saw the buttons come: {came:?}");
    // Two frames and the one in which a page tells of them.
    assert!(seen.iter().flatten().flatten().all(|ms| *ms <= 50.0), "for the page {ages:?}, in the pictures {seen:?}");
}

#[test]
fn five_kinds_in_a_browser() {
    if !asked() || cfg!(target_os = "macos") || browser("five.html").is_none() {
        return;
    }
    all("in a browser", &|kind| {
        let (program, mut args) = browser(&format!("five.html?{kind}")).unwrap();
        for a in args.iter_mut().filter(|a| a.starts_with("--user-data-dir=")) {
            a.push_str(kind);
        }
        args.push("--autoplay-policy=no-user-gesture-required".into());
        let app = if cfg!(target_os = "linux") {
            // There it names what it shows only when Meccha opens it.
            call("model", json!({"action": "open", "name": program, "args": args}));
            None
        } else {
            run(&program, &args)
        };
        (app, Box::new(score))
    });
}
