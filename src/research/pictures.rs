//! Pictures on the web, for a model that has to see how something looks:
//! which ones a page shows, where the full-size file is, and one numbered
//! sheet of them. No network here (`tools::web` does that).

use super::html::{Dom, Node};
use super::rank;
use image::{imageops, Rgb, RgbImage, RgbaImage};
use reqwest::Url;
use serde_json::Value;

/// A picture a page shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    /// The full-size file, and what the page itself shows (it may be all
    /// there is).
    pub url: String,
    pub shown: String,
    /// The page it was found on.
    pub page: String,
    /// Its caption, alternative text or file name.
    pub about: String,
    /// Its format and rough size: pictures made for one purpose share them.
    pub kind: String,
    pub score: f64,
}

/// A thumbnail's address, turned into the full-size file's where the
/// address itself says how (wiki thumbnails, resizing suffixes).
pub fn full_size(url: &str) -> String {
    let mut url = url.to_string();
    // …/File.png/revision/latest/scale-to-width-down/180?cb=1
    if let Some(at) = url.find("/revision/latest").filter(|_| !url.contains("format=original")) {
        // The file itself, not a smaller copy in another format.
        let query = url.find('?').map(|q| format!("&{}", &url[q + 1..])).unwrap_or_default();
        url = format!("{}/revision/latest?format=original{query}", &url[..at]);
    }
    // …/thumb/a/ab/File.png/120px-File.png
    if let Some(at) = url.find("/thumb/") {
        let rest = &url[at + 7..];
        if let Some((file, last)) = rest.rsplit_once('/') {
            if last.contains("px-") {
                url = format!("{}/{file}", &url[..at]);
            }
        }
    }
    // …/thumbs/thumbs_photo.jpg, …/photo-300x200.jpg
    url = url.replace("/thumbs/thumbs_", "/");
    let end = url.find('?').unwrap_or(url.len());
    if let Some(dot) = url[..end].rfind('.') {
        if let Some((stem, size)) = url[..dot].rsplit_once('-') {
            if size.split_once('x').is_some_and(|(w, h)| w.len() >= 2 && h.len() >= 2 && (w.to_string() + h).bytes().all(|b| b.is_ascii_digit())) {
                url = format!("{stem}{}", &url[dot..]);
            }
        }
    }
    url
}

pub fn file_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let path = path.split("/revision/").next().unwrap_or(path);
    super::backends::percent_decode(path.rsplit('/').next().unwrap_or("")).replace(['_', '-', '+'], " ")
}

fn is_picture_name(url: &str) -> bool {
    let name = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    [".png", ".gif", ".jpg", ".jpeg", ".webp", ".bmp"].iter().any(|e| name.ends_with(e) || name.contains(&format!("{e}/")))
}

fn scored(url: String, shown: String, about: String, terms: &[String], place: usize) -> Picture {
    let about = super::shorten(&about.split_whitespace().collect::<Vec<_>>().join(" "), 120);
    // What it is called says most; a page's first pictures are its subject.
    // A site about the subject has it in its addresses.
    let address = url.to_lowercase();
    let at_home = terms.iter().filter(|t| address.contains(t.as_str())).count() as f64 / terms.len().max(1) as f64;
    let score = rank::coverage(&rank::plain(&format!("{about} {}", file_name(&url))), terms) + at_home / 2.0 + 0.2 / (1.0 + place as f64 / 8.0);
    Picture { url, shown, page: String::new(), about, kind: String::new(), score }
}

/// Words that name a part of a page, not its subject, in the name of a file
/// or a class. The first ones always; the others not where the file is also
/// called what is looked for.
const PARTS: &[&str] = &["logo", "logos", "favicon", "btn", "spinner", "avatar"];
const MAY_BE_PARTS: &[&str] = &["icon", "icons", "button", "buttons", "badge"];
/// Where a click on a picture leads when it is there to be clicked: a whole
/// step of an address, without its ending and dashes.
const DOORS: &[&str] = &["cart", "addtocart", "basket", "checkout", "login", "signin", "signup", "wishlist", "share", "subscribe"];

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase)
}

/// Whether `name` (of a file or a class) says that this is a part of a page.
/// Who looks for logos finds logos. `about`: what the picture is called.
fn named_a_part(name: &str, about: &str, terms: &[String]) -> bool {
    let asked = |part: &str| terms.iter().any(|t| t.trim_end_matches('s') == part.trim_end_matches('s'));
    let is_it = || rank::coverage(&rank::plain(about), terms) >= 0.5;
    words(name).any(|w| { let w = w.trim_end_matches(|c: char| c.is_ascii_digit()).to_string(); !asked(&w) && (PARTS.contains(&w.as_str()) || MAY_BE_PARTS.contains(&w.as_str()) && !is_it()) })
}

/// Whether a picture belongs to the page and not to its subject, by where it
/// stands, what its place is called and where a click on it leads.
fn part_of_the_page(dom: &Dom, id: usize, base: &Url, about: &str, terms: &[String]) -> bool {
    let node = &dom.nodes[id];
    // A picture with places to click on is a menu.
    if node.attr("usemap").is_some() {
        return true;
    }
    let above: Vec<usize> = std::iter::successors(node.parent, |p| dom.nodes[*p].parent).collect();
    let within = |tags: &[&str], roles: &[&str]| above.iter().any(|p| { let n = &dom.nodes[*p]; tags.contains(&n.tag.as_str()) || n.attr("role").is_some_and(|r| roles.contains(&r)) });
    if within(&["nav", "footer", "button", "dialog"], &["navigation", "contentinfo", "button", "dialog"]) {
        return true;
    }
    // The head of an article shows its subject, that of a page the site.
    if within(&["header"], &["banner"]) && !within(&["article", "main"], &["main"]) {
        return true;
    }
    let called = |n: usize| [dom.nodes[n].attr("class"), dom.nodes[n].attr("id")].into_iter().flatten().any(|c| named_a_part(c, about, terms));
    if called(id) || above.first().is_some_and(|p| called(*p)) {
        return true;
    }
    // One that is called no more than what it is there for.
    if node.attr("alt").is_some_and(|alt| alt.split_whitespace().count() <= 5 && named_a_part(alt, about, terms)) {
        return true;
    }
    let link = above.iter().take(4).find(|p| dom.nodes[**p].tag == "a").and_then(|p| dom.nodes[*p].attr("href")).and_then(|h| base.join(h).ok());
    link.is_some_and(|l| {
        let home = l.host_str() == base.host_str() && l.path() == "/" && l.query().is_none() && base.path() != "/";
        let mut steps = l.path().split('/').map(|s| s.split('.').next().unwrap_or(s).to_lowercase().replace(['-', '_'], ""));
        home || steps.any(|s| DOORS.contains(&s.as_str()))
    })
}

/// Whether a picture of this size is a line of writing, a bar or a button:
/// what pages are put together from.
pub fn a_strip(w: u32, h: u32) -> bool {
    (w >= h * 5 && h < 160) || (w > h * 2 && h < 32)
}

/// Without what every page of a site shows, and what it is called says
/// nothing of what is looked for. Its front page shows the best of the others.
pub fn without_the_sites_own(lists: &mut [Vec<Picture>], query: &str) {
    let terms = rank::content_terms(&rank::plain(query));
    let mut on: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    for p in lists.iter().flatten() {
        let pages = on.entry(p.url.clone()).or_default();
        if !pages.contains(&p.page) {
            pages.push(p.page.clone());
        }
    }
    let inner = |page: &str| Url::parse(page).is_ok_and(|u| u.path() != "/");
    let of_a_site = |p: &Picture| on.get(&p.url).is_some_and(|pages| inner(&p.page) && pages.iter().any(|o| *o != p.page && inner(o) && super::host_of(o) == super::host_of(&p.page)));
    for list in lists.iter_mut() {
        list.retain(|p| !of_a_site(p) || rank::coverage(&rank::plain(&format!("{} {}", p.about, file_name(&p.url))), &terms) > 0.0);
    }
}

/// Where the picture of an `img` is. Pages load pictures late: the real
/// address is in data-src.
fn address(img: &Node) -> Option<&str> {
    let lazy = ["data-src", "data-original", "data-lazy-src"].iter().find_map(|k| img.attr(k));
    let largest = img.attr("srcset").or_else(|| img.attr("data-srcset")).and_then(|s| s.split(',').next_back()).and_then(|s| s.split_whitespace().next());
    lazy.or(largest).or_else(|| img.attr("src")).filter(|s| !s.starts_with("data:"))
}

/// The pictures of an HTML page, best for `query` first.
pub fn of_page(html: &str, base: &Url, query: &str) -> Vec<Picture> {
    let dom = Dom::parse(html);
    let terms = rank::content_terms(&rank::plain(query));
    let mut out: Vec<Picture> = Vec::new();
    let mut push = |raw: &str, about: String, place: usize| {
        let Ok(url) = base.join(raw.trim()) else { return };
        if !matches!(url.scheme(), "http" | "https") || url.path().to_ascii_lowercase().ends_with(".svg") {
            return;
        }
        let (shown, url) = (url.to_string(), full_size(url.as_str()));
        let new = scored(url, shown, about, &terms, place);
        // The link around a picture comes first and says nothing about it.
        match out.iter_mut().find(|p| p.url == new.url) {
            Some(old) if old.about.trim().is_empty() && !new.about.trim().is_empty() => *old = new,
            Some(_) => {}
            None => out.push(new),
        }
    };
    let mut place = 0;
    // The same picture again and again is an ornament; a row of slides may
    // hold each of its own three times.
    let mut times: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for src in dom.nodes.iter().filter(|n| n.tag == "img").filter_map(address) {
        *times.entry(src).or_default() += 1;
    }
    let mut preview = None;
    for (id, node) in dom.nodes.iter().enumerate() {
        match node.tag.as_str() {
            "img" => {
                let side = |k: &str| node.attr(k).and_then(|v| v.trim_end_matches("px").parse::<u32>().ok());
                // Icons and tracking pixels say so themselves.
                if side("width").is_some_and(|w| w < 24) || side("height").is_some_and(|h| h < 24) {
                    continue;
                }
                let Some(src) = address(node).filter(|s| times.get(s).is_none_or(|n| *n <= 3)) else { continue };
                // A picture that links to its own larger file.
                let link = node.parent.and_then(|p| dom.nodes.get(p)).filter(|p| p.tag == "a").and_then(|p| p.attr("href")).filter(|h| is_picture_name(h));
                let mut about = [node.attr("alt"), node.attr("title")].into_iter().flatten().filter(|t| !t.trim().is_empty()).collect::<Vec<_>>().join(" · ");
                // A figure's own caption.
                let mut up = node.parent;
                for _ in 0..4 {
                    let Some(p) = up else { break };
                    if matches!(dom.nodes[p].tag.as_str(), "figure" | "td" | "li") {
                        about = format!("{about} {}", super::shorten(&dom.text_of(p), 80));
                        break;
                    }
                    up = dom.nodes[p].parent;
                }
                if part_of_the_page(&dom, id, base, &format!("{about} {}", file_name(src)), &terms) {
                    continue;
                }
                push(link.unwrap_or(src), about, place);
                place += 1;
            }
            "a" if node.attr("href").is_some_and(is_picture_name) => {
                push(node.attr("href").unwrap_or(""), dom.text_of(id), place);
            }
            "meta" if matches!(node.attr("property").or_else(|| node.attr("name")), Some("og:image" | "twitter:image")) => {
                preview = preview.or(node.attr("content"));
            }
            _ => {}
        }
    }
    // What a page sends along with its address is often a card with its name:
    // only where it has no pictures at all before its scripts run.
    if let Some(preview) = preview.filter(|_| !dom.nodes.iter().any(|n| n.tag == "img")) {
        push(preview, String::new(), 0);
    }
    out.retain(|p| !named_a_part(&file_name(&p.url), &format!("{} {}", p.about, file_name(&p.url)), &terms));
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out
}

/// What to ask a wiki (MediaWiki, the software of most of them) about its
/// pictures, through the interface made for programs, which also answers
/// when the page itself only serves browsers.
pub struct WikiQuestions {
    /// The pictures of the page.
    pub page: String,
    /// Those of the whole wiki, from several places in the alphabet.
    pub library: Vec<String>,
}

pub fn wiki_questions(page: &str) -> Vec<WikiQuestions> {
    let Ok(url) = Url::parse(page) else { return Vec::new() };
    let Some((_, title)) = url.path().split_once("/wiki/") else { return Vec::new() };
    let Some(host) = url.host_str().filter(|_| !title.is_empty()) else { return Vec::new() };
    let facts = "url%7Csize%7Cmime&format=json";
    ["/api.php", "/w/api.php"]
        .iter()
        .map(|path| {
            let api = format!("{}://{host}{path}?action=query", url.scheme());
            WikiQuestions {
                page: format!("{api}&titles={title}&generator=images&gimlimit=100&prop=imageinfo&iiprop={facts}"),
                library: ["", "&aifrom=D", "&aifrom=J", "&aifrom=P"].map(|from| format!("{api}&list=allimages&ailimit=500&aiprop={facts}{from}")).to_vec(),
            }
        })
        .collect()
}

/// What a large collection holds, at a glance: more of the kinds in `like`
/// first, then two of every kind, the most common kinds first.
pub fn sample(pictures: Vec<Picture>, like: &[Picture]) -> Vec<Picture> {
    const MORE: usize = 12;
    let mut kinds: Vec<(String, Vec<Picture>)> = Vec::new();
    for p in pictures.into_iter().filter(|p| !like.iter().any(|l| l.url == p.url)) {
        match kinds.iter_mut().find(|(k, _)| *k == p.kind) {
            Some((_, list)) => list.push(p),
            None => kinds.push((p.kind.clone(), vec![p])),
        }
    }
    kinds.sort_by_key(|(_, list)| std::cmp::Reverse(list.len()));
    let mut out: Vec<Picture> = Vec::new();
    for (kind, list) in &mut kinds {
        if like.iter().any(|l| l.kind == *kind) {
            // Spread over the whole list, not the first of the alphabet.
            let every = list.len().div_ceil(MORE).max(1);
            out.extend(std::mem::take(list).into_iter().step_by(every));
        }
    }
    let mut lists: Vec<_> = kinds.into_iter().map(|(_, list)| list.into_iter()).collect();
    for _ in 0..2 {
        out.extend(lists.iter_mut().filter_map(Iterator::next));
    }
    out
}

/// Two pictures look the same when these agree (nearly): brighter or darker
/// than the next, on a 9×8 copy.
pub fn looks(img: &RgbaImage) -> u64 {
    let small = imageops::resize(img, 9, 8, imageops::FilterType::Triangle);
    let light = |x, y| {
        let p = small.get_pixel(x, y);
        (p[0] as u32 * 3 + p[1] as u32 * 6 + p[2] as u32) * p[3] as u32 + (255 - p[3] as u32) * 1_280
    };
    (0..64).fold(0, |bits, i| bits << 1 | u64::from(light(i % 8, i / 8) > light(i % 8 + 1, i / 8)))
}

/// The best `count`, varied: each further one from the same source has to be
/// that much better.
pub fn choose(lists: Vec<Vec<Picture>>, count: usize) -> Vec<Picture> {
    let mut lists: Vec<(usize, std::vec::IntoIter<Picture>)> = lists.into_iter().map(|l| (0, l.into_iter())).collect();
    let mut out: Vec<Picture> = Vec::new();
    while out.len() < count {
        let worth = |(taken, list): &(usize, std::vec::IntoIter<Picture>)| list.as_slice().first().map(|p| p.score - *taken as f64 * 0.06);
        let Some(best) = (0..lists.len()).filter(|i| worth(&lists[*i]).is_some()).max_by(|a, b| worth(&lists[*a]).partial_cmp(&worth(&lists[*b])).unwrap_or(std::cmp::Ordering::Equal)) else { break };
        lists[best].0 += 1;
        if let Some(p) = lists[best].1.next().filter(|p| !out.iter().any(|o| o.url == p.url)) {
            out.push(p);
        }
    }
    out
}

/// The pictures in a wiki's answer to [`wiki_questions`].
pub fn of_wiki(json: &str, query: &str) -> Vec<Picture> {
    let terms = rank::content_terms(&rank::plain(query));
    let Ok(answer) = serde_json::from_str::<Value>(json) else { return Vec::new() };
    let query = &answer["query"];
    // A page's pictures carry their facts one level down; the library's are flat.
    let own = query["pages"].as_object().into_iter().flat_map(|pages| pages.values()).filter_map(|p| Some((p["title"].as_str()?, p["imageinfo"].get(0)?)));
    let all = query["allimages"].as_array().into_iter().flatten().filter_map(|p| Some((p["name"].as_str()?, p)));
    let mut out: Vec<Picture> = own
        .chain(all)
        .filter_map(|(title, info)| {
            let (w, h) = (info["width"].as_u64()?, info["height"].as_u64()?);
            let mime = info["mime"].as_str()?;
            if w < 24 || h < 24 || !mime.starts_with("image/") || mime.contains("svg") {
                return None;
            }
            let url = info["url"].as_str()?;
            if named_a_part(&file_name(url), &format!("{title} {}", file_name(url)), &terms) {
                return None;
            }
            // The originals of a photo archive can be huge: its large copy.
            let shown = info["thumburl"].as_str().filter(|_| info["size"].as_u64().unwrap_or(0) > 4 << 20).map(str::to_string);
            let mut picture = scored(shown.unwrap_or_else(|| full_size(url)), url.to_string(), title.trim_start_matches("File:").replace('_', " "), &terms, 8);
            // Half-octave steps of size: 100×100 and 104×96 are one kind.
            let step = |n: u64| ((n as f64).log2() * 2.0).round() as u32;
            picture.kind = format!("{mime} {} {}", step(w), step(h));
            Some(picture)
        })
        .collect();
    out.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.url.cmp(&b.url)));
    out
}

const SHEET: u32 = 1_400;
const CELL: u32 = 230;

/// All pictures on one sheet, numbered from 1. Small ones are enlarged
/// without blurring, so their real detail shows.
pub fn sheet(pictures: &[RgbaImage]) -> Option<Vec<u8>> {
    if pictures.is_empty() {
        return None;
    }
    let columns = (pictures.len() as u32).min(SHEET / CELL);
    let rows = (pictures.len() as u32).div_ceil(columns);
    let mut out = RgbImage::from_pixel(columns * CELL, rows * CELL, Rgb([222, 222, 222]));
    for (i, picture) in pictures.iter().enumerate() {
        let (w, h) = picture.dimensions();
        let room = CELL - 10;
        let scale = (room as f64 / w as f64).min(room as f64 / h as f64);
        let scale = if scale >= 1.0 { scale.floor().min(6.0) } else { scale };
        let (sw, sh) = (((w as f64 * scale) as u32).max(1), ((h as f64 * scale) as u32).max(1));
        let shown = imageops::resize(picture, sw, sh, if scale >= 1.0 { imageops::FilterType::Nearest } else { imageops::FilterType::Triangle });
        let (x, y) = (i as u32 % columns * CELL, i as u32 / columns * CELL);
        for (px, py, p) in shown.enumerate_pixels() {
            let (at, a) = (out.get_pixel_mut(x + 5 + (room - sw) / 2 + px, y + 5 + (room - sh) / 2 + py), p[3] as u32);
            *at = Rgb([0, 1, 2].map(|c| ((p[c] as u32 * a + at[c] as u32 * (255 - a)) / 255) as u8));
        }
        meccha_paint::number(&mut out, i + 1, x, y);
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    out.write_to(&mut bytes, image::ImageFormat::Png).ok()?;
    Some(bytes.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_gives_its_pictures_at_full_size_best_first() {
        let html = r#"<html><head><meta property="og:image" content="/card.png"></head><body>
            <img src="data:image/gif;base64,AAA" data-src="https://img.example/a/0/03/Tower.gif/revision/latest/scale-to-width-down/180?cb=9" alt="Tower at night">
            <figure><a href="big/bridge.jpg"><img src="small/bridge.jpg"></a><figcaption>The old bridge</figcaption></figure>
            <img src="/icon.png" width="16"><img src="x.svg"><img src="/w/thumb/a/ab/Gate.png/120px-Gate.png"></body></html>"#;
        let found = of_page(html, &Url::parse("https://a.example/wiki/").unwrap(), "tower at night picture");
        let urls: Vec<&str> = found.iter().map(|p| p.url.as_str()).collect();
        assert_eq!(urls[0], "https://img.example/a/0/03/Tower.gif/revision/latest?format=original&cb=9", "{found:?}");
        assert!(urls.contains(&"https://a.example/wiki/big/bridge.jpg") && urls.contains(&"https://a.example/w/a/ab/Gate.png"), "{urls:?}");
        assert_eq!(urls.len(), 3, "no icon, no vector drawing, no card: {urls:?}");
        let alone = of_page(r#"<meta property="og:image" content="/card.png"><script src="app.js"></script>"#, &Url::parse("https://a.example/x").unwrap(), "tower");
        assert_eq!(alone.len(), 1, "nothing of its own yet: {alone:?}");
        assert!(found.iter().any(|p| p.about.contains("The old bridge")));
        assert_eq!(full_size("https://a.example/up/gate-300x200.jpg?x=1"), "https://a.example/up/gate.jpg?x=1");
        assert_eq!(full_size("https://a.example/g/thumbs/thumbs_gate.jpg"), "https://a.example/g/gate.jpg");
        assert_eq!(full_size("https://a.example/route-66.jpg"), "https://a.example/route-66.jpg");
    }

    #[test]
    fn what_a_page_is_made_of_is_no_picture_of_its_subject() {
        let html = r##"<body><header><a href="/"><img src="/paper-lamp-shop.png" alt="Paper lamps"></a></header><nav><img src="n1.jpg"></nav>
            <img src="head.gif" usemap="#m"><a href="/index.html"><img src="i.jpg"></a><a href="/"><img src="home.jpg" alt="Paper lamps"></a>
            <main><header><img src="lamp-on-a-table.jpg"></header><img src="7.png"><a href="/lamp/7"><img src="8.png" class="gallery"></a>
            <a href="/cgi/addtocart.cgi?id=7"><img src="add.gif"></a><img src="s.png"><img src="s.png"><img src="s.png"><img src="s.png">
            <span class="user-avatar"><img src="ann.jpg"></span><img src="lamp-button.jpg" alt="A paper lamp and its button"><img src="buy-button.png"><img src="logo1.jpg"><img src="bob.jpg" alt="Bob's user avatar"></main>
            <footer><img src="card.png"></footer></body>"##;
        let of = |query: &str| { let mut names: Vec<String> = of_page(html, &Url::parse("https://a.example/lamps").unwrap(), query).iter().map(|p| p.url.rsplit('/').next().unwrap().to_string()).collect(); names.sort(); names };
        assert_eq!(of("paper lamp"), ["7.png", "8.png", "i.jpg", "lamp-button.jpg", "lamp-on-a-table.jpg"]);
        assert!(of("buy buttons").contains(&"buy-button.png".to_string()), "who looks for buttons finds them");
        for (w, h, strip) in [(595, 45, true), (100, 26, true), (40, 40, false), (16, 16, false), (260, 416, false), (3_000, 500, false), (30, 90, false)] {
            assert_eq!(a_strip(w, h), strip, "{w}×{h}");
        }
    }

    #[test]
    fn what_every_page_of_a_site_shows_is_the_sites_own() {
        let of = |page: &str, files: &[&str]| files.iter().map(|f| Picture { page: page.into(), ..scored(format!("https://i.example/{f}"), String::new(), String::new(), &[], 0) }).collect::<Vec<_>>();
        let mut lists = vec![of("https://a.example/1", &["head.jpg", "lamp.jpg", "one.jpg"]), of("https://a.example/2", &["head.jpg", "lamp.jpg"]), of("https://b.example/", &["one.jpg"])];
        without_the_sites_own(&mut lists, "a lamp");
        let left: Vec<usize> = lists.iter().map(Vec::len).collect();
        assert_eq!(left, [2, 1, 1], "{lists:?}");
    }

    #[test]
    fn a_wiki_is_asked_through_its_own_interface() {
        let questions = wiki_questions("https://some.wiki.example/wiki/Old_Tower");
        assert!(questions[0].page.starts_with("https://some.wiki.example/api.php?action=query&titles=Old_Tower&generator=images"));
        assert!(wiki_questions("https://a.example/page").is_empty());
        let json = r#"{"query":{"pages":{"1":{"title":"File:Tower.gif","imageinfo":[{"width":50,"height":100,"url":"https://i.example/Tower.gif","mime":"image/gif"}]},
            "2":{"title":"File:Map.jpg","imageinfo":[{"width":900,"height":400,"url":"https://i.example/Map.jpg","mime":"image/jpeg"}]},
            "3":{"title":"File:Dot.png","imageinfo":[{"width":8,"height":8,"url":"https://i.example/Dot.png","mime":"image/png"}]}}}}"#;
        let found = of_wiki(json, "tower");
        assert_eq!(found.iter().map(|p| p.about.as_str()).collect::<Vec<_>>(), ["Tower.gif", "Map.jpg"]);
        let library: Vec<String> = (0..60).map(|i| format!(r#"{{"name":"N_{i}.png","width":{0},"height":{0},"url":"https://i.example/{i}.png","mime":"image/png"}}"#, if i % 20 == 0 { 640 } else { 100 })).collect();
        let all = of_wiki(&format!(r#"{{"query":{{"allimages":[{}]}}}}"#, library.join(",")), "x");
        assert_eq!(sample(all.clone(), &[]).len(), 4, "two of each kind");
        let more = sample(all.clone(), &all[1..2]);
        assert!(more.len() > 8 && more[..6].iter().all(|p| p.kind == all[1].kind && p.url != all[1].url), "{more:?}");
        // A site about something else gives less.
        let of = |host: &str, n: usize| (0..n).map(|i| scored(format!("https://{host}/{i}.png"), String::new(), String::new(), &["tower".to_string()], i)).collect::<Vec<_>>();
        let chosen = choose(vec![of("elsewhere.example", 9), of("tower.example", 9)], 9);
        assert!(chosen.iter().filter(|p| p.url.contains("//tower.")).count() >= 7, "{chosen:?}");
        assert!(of_wiki("not json", "x").is_empty());
    }

    #[test]
    fn the_sheet_enlarges_small_pictures_without_blur() {
        let small = RgbaImage::from_fn(20, 40, |x, _| if x < 10 { image::Rgba([250, 0, 0, 255]) } else { image::Rgba([0, 0, 250, 255]) });
        let bytes = sheet(&[small, RgbaImage::from_pixel(3_000, 1_000, image::Rgba([0, 200, 0, 255]))]).unwrap();
        let sheet = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(sheet.dimensions(), (2 * CELL, CELL));
        let colors: std::collections::HashSet<_> = (20..210).map(|x| *sheet.get_pixel(x, 120)).collect();
        assert_eq!(colors, [Rgb([222, 222, 222]), Rgb([250, 0, 0]), Rgb([0, 0, 250])].into_iter().collect(), "no mixed colors");
        assert!(super::sheet(&[]).is_none());
        let big = imageops::resize(&sheet_like(), 90, 80, imageops::FilterType::Triangle);
        assert!((looks(&sheet_like()) ^ looks(&big)).count_ones() < 4);
    }

    fn sheet_like() -> RgbaImage {
        RgbaImage::from_fn(180, 160, |x, y| image::Rgba([(x * 255 / 180) as u8, ((x / 40 + y / 40) % 2 * 200) as u8, 90, 255]))
    }
}
