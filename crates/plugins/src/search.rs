//! Finding a plugin from a person's own words. They say what they want
//! ("make my character talk"), not what it is called, so a word also finds
//! what means the same, and a word that few plugins have says more than one
//! that many have.

use crate::market::Entry;

/// Words that say nothing about what is wanted.
const EMPTY: &str = "a about after again all already also an and another any anybody anyone are as at be because been before being but by can could did do does done down each else ever every everyone for from get give go had has have having help here hey hi how i if in into is it its just kind let like lot make making me mine more most much must my need needs never new nice no not now of off on or other others our out over own please put really same should since so some somebody somehow someone something still stuff such take than that the their them then there these they thing things this those through to today too turn two until up us use using very want was way we what when where which while who will with work would yes you your";

/// Everyday words that mean the same here, a line for each meaning.
const SAME: &[&str] = &[
    "talk speak say speech voice spoken narrate narrator narration read aloud loud tts dub audiobook dialogue",
    "transcribe transcript transcription subtitle caption dictation written interview",
    "music song tune melody soundtrack track jingle",
    "sing singer vocal lyric",
    "sound noise audio sfx",
    "beat tempo bpm rhythm",
    "picture image photo photograph photography snapshot pic",
    "draw drawing sketch illustration paint painting art",
    "video film movie clip footage reel",
    "animate animation motion move moving cartoon",
    "3d mesh sculpture model modelling",
    "car vehicle truck motorcycle",
    "house building architecture",
    "game play playable jump platformer arcade puzzle shooter",
    "sprite pixel 8bit retro",
    "browser web website webpage page site online",
    "landscape terrain mountain hill valley island world map",
    "physics collide collision gravity ragdoll fall falling bounce crash smash",
    "material texture surface floor wall brick stone wood wooden",
    "explosion explode particle effect fire smoke magic vfx spark",
    "document letter report paper contract",
    "slide presentation powerpoint deck pitch",
    "spreadsheet excel table sheet budget",
    "security secure hack hacker vulnerability safe exploit attack break breach",
    "slow speed fast performance lag freeze stutter",
    "study research science scientist literature",
    "chart graph plot diagram figure",
    "path navigate navigation pathfinding navmesh route chase enemy monster",
    "block cube voxel minecraft blocky",
    "avatar character person people guy figure npc hero",
    "realistic real lifelike photorealistic",
    "statistic statistics data number",
    "phone app mobile",
    "explain explainer teach tutorial lesson",
    "advert ad advertisement promo commercial launch",
];

/// The part of a word its forms share: `animations`, `animated`, `animate`.
fn stem(word: &str) -> String {
    let mut w = word.to_string();
    for end in ["ations", "ation", "ating", "ated", "ates", "ate", "ings", "ing", "ers", "er", "ies", "ied", "ed", "es", "s", "e", "y"] {
        if let Some(rest) = w.strip_suffix(end) {
            // `sing` is no form of `s`, nor `bus` of `bu`; `glass` keeps its end.
            if rest.chars().count() >= 3 && !(end == "s" && rest.ends_with('s')) {
                w = rest.to_string();
                break;
            }
        }
    }
    // `running`, `run`.
    let mut last = w.chars().rev();
    if let (Some(a), Some(b)) = (last.next(), last.next()) {
        if a == b && w.chars().count() > 3 && !"aeiouls".contains(a) {
            w.pop();
        }
    }
    w
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 1).map(stem).collect()
}

/// What one word of the request may be found by: itself, and what means the same.
struct Wish {
    word: String,
    same: Vec<String>,
}

fn wishes(said: &str) -> Vec<Wish> {
    let plain = said.to_lowercase().replace("8-bit", "8bit").replace("three-d", "3d").replace("3-d", "3d").replace("spread sheet", "spreadsheet");
    let empty: Vec<&str> = EMPTY.split(' ').collect();
    let mut out: Vec<Wish> = Vec::new();
    for raw in plain.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 1 && !empty.contains(w)) {
        let word = stem(raw);
        // Two words for one thing are one wish.
        if out.iter().any(|w| w.word == word || w.same.contains(&word)) {
            continue;
        }
        let same = SAME.iter().map(|line| words(line)).filter(|line| line.contains(&word)).flatten().filter(|w| *w != word).collect();
        out.push(Wish { word, same });
    }
    out
}

/// How well each entry fits `said`, 0 for not at all, and to how much of it
/// (0 to 1). Empty words fit none.
pub fn scores(entries: &[&Entry], said: &str) -> Vec<(f64, f64)> {
    let wishes = wishes(said);
    let texts: Vec<[Vec<String>; 3]> = entries.iter().map(|e| [words(&e.name), words(&e.words.join(" ")), words(&format!("{} {}", e.description, e.category))]).collect();
    // A name says most, then the words chosen for it, then its description.
    let fit = |text: &[Vec<String>; 3], word: &str| {
        let has = |part: &Vec<String>| part.iter().any(|t| t == word || (word.chars().count() >= 4 && t.starts_with(word)));
        [3.0, 2.0, 1.5].into_iter().zip(text).filter(|(_, part)| has(part)).map(|(w, _)| w).fold(0.0, f64::max) + if text.iter().filter(|p| has(p)).count() > 1 { 0.5 } else { 0.0 }
    };
    let mut out = vec![(0.0, 0.0); entries.len()];
    for wish in &wishes {
        let fits: Vec<f64> = texts.iter().map(|t| {
            let same = wish.same.iter().map(|s| fit(t, s)).fold(0.0, f64::max);
            fit(t, &wish.word).max(0.7 * same)
        }).collect();
        let having = fits.iter().filter(|f| **f > 0.0).count() as f64;
        let rare = ((entries.len() as f64 + 1.0) / (having + 0.5)).ln().max(0.1);
        for ((score, share), f) in out.iter_mut().zip(&fits).filter(|(_, f)| **f > 0.0) {
            *score += f * rare;
            *share += 1.0 / wishes.len() as f64;
        }
    }
    out
}
