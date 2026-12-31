//! Seeing what the web shows: the pictures behind a search or a page, saved
//! at full quality and shown together on one numbered sheet.
//!
//! Every page and picture is opened under the same rules as a WebFetch of
//! it (deny rules, the egress gate, private addresses).

use super::web::{fetch_client, read_limited};
use super::{ToolContext, ToolOutcome};
use crate::permissions::Decision;
use crate::research::pictures::{self, Picture};
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde_json::json;
use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;
use tokio::time::Instant;

/// Pages opened for one search, pictures on one sheet, and the time for
/// each half: what came in by then is what is shown.
const PAGES: usize = 8;
const SHOWN: usize = 30;
const FIND: Duration = Duration::from_secs(6);
const GET: Duration = Duration::from_secs(7);
const MAX_PICTURE: usize = 12 << 20;

pub(crate) fn allowed(ctx: &ToolContext, url: &str) -> bool {
    crate::security::egress::check_literal(url).is_ok() && matches!(ctx.permissions.check("WebFetch", &json!({"url": url})), Decision::Allow)
}

async fn get(client: &reqwest::Client, url: &str) -> Option<(String, Vec<u8>)> {
    let response = client.get(url).send().await.ok().filter(|r| r.status().is_success())?;
    let kind = response.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    let (bytes, cut) = read_limited(response, MAX_PICTURE).await.ok()?;
    (!cut).then_some((kind, bytes))
}

/// Everything that finished by the deadline, in the order it was asked for.
/// While nothing `good` has come yet (a slow network, a busy computer), it
/// waits for the first ones, up to three times as long.
async fn by<T>(time: Duration, work: Vec<impl Future<Output = T>>, good: impl Fn(&T) -> bool) -> Vec<T> {
    let start = Instant::now();
    let mut until = start + time * 3;
    let mut running: FuturesUnordered<_> = work.into_iter().enumerate().map(|(i, f)| async move { (i, f.await) }).collect();
    let mut done = Vec::new();
    while let Ok(Some(one)) = tokio::time::timeout_at(until, running.next()).await {
        if good(&one.1) {
            // Late or not, what is nearly here with it may still come.
            until = until.min((start + time).max(Instant::now() + time / 6));
        }
        done.push(one);
    }
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, t)| t).collect()
}

/// What one address offers: each list is a different source.
async fn offers(client: &reqwest::Client, page: &str, query: &str, with_library: bool) -> Vec<Vec<Picture>> {
    let wiki = pictures::wiki_questions(page);
    for api in &wiki {
        // This page's pictures, and a varied sample of all the wiki has.
        let (own, all) = tokio::join!(get(client, &api.page), futures_util::future::join_all(api.library.iter().map(|l| get(client, l))));
        let read = |a: Option<(String, Vec<u8>)>| a.map(|(_, b)| pictures::of_wiki(&String::from_utf8_lossy(&b), query)).unwrap_or_default();
        let own = read(own);
        let mut all: Vec<Picture> = all.into_iter().flat_map(read).collect();
        all.sort_by(|a, b| a.url.cmp(&b.url));
        all.dedup_by(|a, b| a.url == b.url);
        // Several pages of one wiki: its library once is enough.
        let mut all = if with_library { pictures::sample(all, &own) } else { Vec::new() };
        // They are the wiki's, and nothing of what this page is about.
        let home = reqwest::Url::parse(page).ok().and_then(|p| p.join("/").ok()).map_or(String::new(), |h| h.to_string());
        all.iter_mut().for_each(|p| p.page = home.clone());
        if !own.is_empty() || !all.is_empty() {
            return vec![own, all];
        }
    }
    match get(client, page).await {
        Some((kind, bytes)) if kind.contains("html") => match reqwest::Url::parse(page) {
            Ok(base) => vec![pictures::of_page(&String::from_utf8_lossy(&bytes), &base, query)],
            Err(_) => Vec::new(),
        },
        // A wiki asked for pictures on a subject answers with their facts.
        Some((kind, bytes)) if kind.contains("json") => vec![pictures::of_wiki(&String::from_utf8_lossy(&bytes), query)],
        Some((kind, _)) if kind.starts_with("image/") => vec![vec![Picture { url: page.to_string(), shown: page.to_string(), page: page.to_string(), about: String::new(), kind: String::new(), score: 1.0 }]],
        _ => Vec::new(),
    }
}

struct Got {
    bytes: Vec<u8>,
    img: image::RgbaImage,
    about: String,
    from: String,
    name: String,
}

async fn fetch_one(client: &reqwest::Client, picture: Picture) -> Option<Got> {
    let mut found = get(client, &picture.url).await.filter(|(_, b)| image::guess_format(b).is_ok());
    if found.is_none() && picture.shown != picture.url {
        found = get(client, &picture.shown).await;
    }
    let (_, bytes) = found?;
    let format = image::guess_format(&bytes).ok()?;
    let img = image::load_from_memory_with_format(&bytes, format).ok()?.to_rgba8();
    if img.width() < 16 || img.height() < 16 {
        return None;
    }
    let ending = format.extensions_str().first().copied().unwrap_or("png");
    let stem: String = pictures::file_name(&picture.url).chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    let stem = stem.trim_matches('-').trim_end_matches(&format!("-{ending}")).chars().take(40).collect::<String>();
    Some(Got { bytes, img, about: picture.about, from: picture.page, name: format!("{stem}.{ending}") })
}

/// Small ones that nothing is said of, each the only one of its size on a
/// page that shows others: badges and buttons. Pieces of a collection come in
/// numbers.
fn odd_ones(all: &[Got], query: &str) -> Vec<usize> {
    let terms = crate::research::rank::content_terms(&crate::research::rank::plain(query));
    let near = |a: u32, b: u32| a.max(b) as f32 / a.min(b).max(1) as f32 <= 1.5;
    (0..all.len())
        .filter(|&i| {
            let one = &all[i];
            let (w, h) = one.img.dimensions();
            let others: Vec<(u32, u32)> = all.iter().enumerate().filter(|(k, g)| *k != i && g.from == one.from).map(|(_, g)| g.img.dimensions()).collect();
            w * h < 40_000
                && one.about.trim().is_empty()
                && crate::research::rank::coverage(&crate::research::rank::plain(&one.name), &terms) == 0.0
                && others.len() >= 2
                && !others.iter().any(|o| near(o.0, w) && near(o.1, h))
        })
        .collect()
}

pub(crate) fn folder(ctx: &ToolContext, query: &str) -> std::io::Result<PathBuf> {
    let base = crate::permissions::scratch_dir().map(PathBuf::from).unwrap_or_else(|| ctx.session_dir.clone());
    let slug: String = query.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let words: Vec<&str> = slug.split('-').filter(|w| !w.is_empty()).take(6).collect();
    let name = if words.is_empty() { "found".to_string() } else { words.join("-") };
    // Calls that run together each get their own.
    std::fs::create_dir_all(base.join("pictures"))?;
    let mut dir = base.join("pictures").join(&name);
    for n in 2..1_000 {
        match std::fs::create_dir(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => dir = base.join("pictures").join(format!("{name}-{n}")),
            other => {
                other?;
                break;
            }
        }
    }
    Ok(dir)
}

/// The pictures of `pages`, best for `query` first and varied, as text to
/// add to a result and one sheet to look at.
pub async fn gather(ctx: &ToolContext, query: &str, pages: &[String]) -> ToolOutcome {
    let client = match fetch_client() {
        Ok(client) => client,
        Err(e) => return ToolOutcome::err(e),
    };
    let mut open: Vec<String> = Vec::new();
    for page in pages.iter().filter(|p| allowed(ctx, p)) {
        if open.len() < PAGES && !open.contains(page) {
            open.push(page.clone());
        }
    }
    let mut from: Vec<Vec<Picture>> = by(FIND, open
        .iter()
        .enumerate()
        .map(|(i, page)| {
            let with_library = !open[..i].iter().any(|p| crate::research::host_of(p) == crate::research::host_of(page));
            let client = &client;
            async move {
                let mut lists = offers(client, page, query, with_library).await;
                lists.iter_mut().flatten().filter(|p| p.page.is_empty()).for_each(|p| p.page = page.clone());
                lists
            }
        })
        .collect(), |lists| lists.iter().any(|l| !l.is_empty())).await.into_iter().flatten().collect();
    pictures::without_the_sites_own(&mut from, query);
    let mut wanted = pictures::choose(from, SHOWN * 3 / 2);
    wanted.retain(|p| allowed(ctx, &p.url));
    let mut same: Vec<u64> = Vec::new();
    let here: Vec<Got> = by(GET, wanted.into_iter().map(|p| fetch_one(&client, p)).collect(), Option::is_some).await.into_iter().flatten().collect();
    let odd = odd_ones(&here, query);
    let got: Vec<Got> = here
        .into_iter()
        .enumerate()
        .filter(|(i, g)| !odd.contains(i) && !pictures::a_strip(g.img.width(), g.img.height()))
        .map(|(_, g)| g)
        // The same picture from two sites, or in two sizes, is shown once.
        .filter(|g| {
            let looks = pictures::looks(&g.img);
            let new = !same.iter().any(|s| (s ^ looks).count_ones() < 3);
            same.push(looks);
            new
        })
        .take(SHOWN)
        .collect();
    if got.is_empty() {
        return ToolOutcome::err("No pictures could be opened from these pages. Try a page that shows them (a gallery, a wiki page, a shop page), or open it with Browser and take a screenshot.");
    }
    let dir = match folder(ctx, query) {
        Ok(dir) => dir,
        Err(e) => return ToolOutcome::err(format!("Cannot save the pictures: {e}")),
    };
    let mut out = format!("{} pictures, numbered as on the attached sheet and saved as they are on the web in {}:\n", got.len(), meccha_sys::path::shown(&dir));
    let mut read = Vec::new();
    for (i, g) in got.iter().enumerate() {
        let name = format!("{:02}-{}", i + 1, g.name);
        let path = dir.join(&name);
        if std::fs::write(&path, &g.bytes).is_err() {
            continue;
        }
        read.push(path);
        out.push_str(&format!("{}. {name} · {}×{}", i + 1, g.img.width(), g.img.height()));
        if !g.about.is_empty() {
            out.push_str(&format!(" · {}", g.about));
        }
        out.push_str(&format!(" · on {}\n", g.from));
    }
    ctx.state.read_files.lock().unwrap().extend(read);
    out.push_str("The ones that show the real thing are your references: Read one closely, Compare measures it exactly, and Compare with several of them as reference tells whether your own piece belongs with them; Paint with trace opens one as a scene you can build from. WebSearch or WebFetch with pictures on a better page finds more of one kind.");
    let sheet = pictures::sheet(&got.iter().map(|g| g.img.clone()).collect::<Vec<_>>());
    let image = sheet.and_then(|png| {
        let path = dir.join("sheet.png");
        let _ = std::fs::write(&path, &png);
        super::paint::attach(png, meccha_sys::path::shown(&path))
    });
    ToolOutcome { output: out, is_error: false, image }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lone_button_is_left_out_and_the_pieces_of_a_collection_stay() {
        let got = |w: u32, h: u32, name: &str, about: &str, from: &str| Got { bytes: Vec::new(), img: image::RgbaImage::new(w, h), about: about.into(), from: from.into(), name: name.into() };
        let all = [
            got(294, 294, "x1.jpg", "Paper lamp", "a"),
            got(94, 85, "buyonline3.jpg", "", "a"),
            got(618, 518, "plan.png", "", "a"),
            got(40, 40, "1.png", "", "b"),
            got(48, 40, "2.png", "", "b"),
            got(56, 56, "3.png", "", "b"),
            got(90, 90, "alone.png", "", "c"),
        ];
        assert_eq!(odd_ones(&all, "paper lamp"), [1]);
    }
}
