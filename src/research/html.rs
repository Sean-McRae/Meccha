//! HTML to readable text: a forgiving tokenizer into a small arena DOM,
//! readability-style main-content selection, and a Markdown-ish renderer that
//! keeps headings (with offsets for an outline), lists, code blocks, tables
//! and links.

use regex::Regex;
use std::sync::OnceLock;

/// Decode HTML character references in one pass (so `&amp;lt;` stays `&lt;`).
pub fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"&(#[xX][0-9a-fA-F]{1,6}|#[0-9]{1,7}|[a-zA-Z][a-zA-Z0-9]{1,10});").unwrap());
    re.replace_all(text, |caps: &regex::Captures| {
        let name = &caps[1];
        let decoded = if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32).map(|c| c.to_string())
        } else if let Some(dec) = name.strip_prefix('#') {
            dec.parse::<u32>().ok().and_then(char::from_u32).map(|c| c.to_string())
        } else {
            named_entity(name).map(str::to_string)
        };
        decoded.unwrap_or_else(|| caps[0].to_string())
    })
    .into_owned()
}

fn named_entity(name: &str) -> Option<&'static str> {
    Some(match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "ensp" | "emsp" | "thinsp" => " ",
        "mdash" => "—",
        "ndash" => "–",
        "hellip" => "…",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "laquo" => "«",
        "raquo" => "»",
        "middot" => "·",
        "bull" => "•",
        "copy" => "©",
        "reg" => "®",
        "trade" => "™",
        "times" => "×",
        "divide" => "÷",
        "larr" => "←",
        "rarr" => "→",
        "uarr" => "↑",
        "darr" => "↓",
        "harr" => "↔",
        "rArr" => "⇒",
        "le" => "≤",
        "ge" => "≥",
        "ne" => "≠",
        "deg" => "°",
        "para" => "¶",
        "sect" => "§",
        "zwj" | "zwnj" | "shy" => "",
        _ => return OTHER_ENTITIES.split_whitespace().find_map(|e| e.strip_prefix(name).filter(|c| c.chars().count() == 1)),
    })
}

/// The other names of HTML 4, each with its character behind it: pages in most
/// languages but English write their letters so.
const OTHER_ENTITIES: &str = "iexcl¡ cent¢ pound£ curren¤ yen¥ brvbar¦ uml¨ ordfª not¬ macr¯ plusmn± sup2² sup3³ acute´ microµ cedil¸ sup1¹ ordmº frac14¼ frac12½ frac34¾ iquest¿ AgraveÀ AacuteÁ AcircÂ \
    AtildeÃ AumlÄ AringÅ AEligÆ CcedilÇ EgraveÈ EacuteÉ EcircÊ EumlË IgraveÌ IacuteÍ IcircÎ IumlÏ ETHÐ NtildeÑ OgraveÒ OacuteÓ OcircÔ OtildeÕ OumlÖ OslashØ UgraveÙ UacuteÚ \
    UcircÛ UumlÜ YacuteÝ THORNÞ szligß agraveà aacuteá acircâ atildeã aumlä aringå aeligæ ccedilç egraveè eacuteé ecircê eumlë igraveì iacuteí icircî iumlï ethð ntildeñ \
    ograveò oacuteó ocircô otildeõ oumlö oslashø ugraveù uacuteú ucircû uumlü yacuteý thornþ yumlÿ OEligŒ oeligœ ScaronŠ scaronš YumlŸ fnofƒ circˆ tilde˜ AlphaΑ BetaΒ GammaΓ \
    DeltaΔ EpsilonΕ ZetaΖ EtaΗ ThetaΘ IotaΙ KappaΚ LambdaΛ MuΜ NuΝ XiΞ OmicronΟ PiΠ RhoΡ SigmaΣ TauΤ UpsilonΥ PhiΦ ChiΧ PsiΨ OmegaΩ alphaα betaβ gammaγ deltaδ epsilonε zetaζ \
    etaη thetaθ iotaι kappaκ lambdaλ muμ nuν xiξ omicronο piπ rhoρ sigmafς sigmaσ tauτ upsilonυ phiφ chiχ psiψ omegaω thetasymϑ upsihϒ pivϖ sbquo‚ bdquo„ dagger† Dagger‡ \
    permil‰ prime′ Prime″ lsaquo‹ rsaquo› oline‾ frasl⁄ euro€ imageℑ weierp℘ realℜ alefsymℵ crarr↵ lArr⇐ uArr⇑ dArr⇓ hArr⇔ forall∀ part∂ exist∃ empty∅ nabla∇ isin∈ notin∉ ni∋ \
    prod∏ sum∑ minus− lowast∗ radic√ prop∝ infin∞ ang∠ and∧ or∨ cap∩ cup∪ int∫ there4∴ sim∼ cong≅ asymp≈ equiv≡ sub⊂ sup⊃ nsub⊄ sube⊆ supe⊇ oplus⊕ otimes⊗ perp⊥ sdot⋅ lceil⌈ \
    rceil⌉ lfloor⌊ rfloor⌋ lang〈 rang〉 loz◊ spades♠ clubs♣ hearts♥ diams♦";

// ── DOM ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct Node {
    /// Lowercase tag name; empty for text nodes.
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub text: String,
    pub children: Vec<usize>,
    pub parent: Option<usize>,
}

impl Node {
    fn is_text(&self) -> bool {
        self.tag.is_empty()
    }
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

#[derive(Debug)]
pub struct Dom {
    pub nodes: Vec<Node>,
}

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr",
];
/// Raw-text elements whose content is dropped.
const DROP_RAW: &[&str] = &["script", "style", "template"];
/// Raw-text elements whose content is kept as text.
const KEEP_RAW: &[&str] = &["textarea", "title", "xmp", "plaintext"];

impl Dom {
    pub fn parse(html: &str) -> Dom {
        let mut nodes = vec![Node { tag: "#root".into(), attrs: vec![], text: String::new(), children: vec![], parent: None }];
        let mut stack: Vec<usize> = vec![0];
        let bytes = html.as_bytes();
        let lower = html.to_ascii_lowercase();
        let mut i = 0usize;
        let mut text_start = 0usize;
        let push_text = |nodes: &mut Vec<Node>, stack: &[usize], raw: &str| {
            if raw.is_empty() {
                return;
            }
            let parent = *stack.last().unwrap();
            let id = nodes.len();
            nodes.push(Node { tag: String::new(), attrs: vec![], text: unescape(raw), children: vec![], parent: Some(parent) });
            nodes[parent].children.push(id);
        };
        while i < bytes.len() {
            if bytes[i] != b'<' {
                i += 1;
                continue;
            }
            let rest = &html[i..];
            // Comments, doctype, processing instructions, CDATA.
            if rest.starts_with("<!--") {
                push_text(&mut nodes, &stack, &html[text_start..i]);
                let end = lower[i + 4..].find("-->").map(|p| i + 4 + p + 3).unwrap_or(bytes.len());
                i = end;
                text_start = i;
                continue;
            }
            if rest.starts_with("<!") || rest.starts_with("<?") {
                push_text(&mut nodes, &stack, &html[text_start..i]);
                let end = html[i..].find('>').map(|p| i + p + 1).unwrap_or(bytes.len());
                i = end;
                text_start = i;
                continue;
            }
            let closing = rest.starts_with("</");
            let name_start = i + if closing { 2 } else { 1 };
            let name_len = html[name_start..]
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b':')
                .count();
            if name_len == 0 || !bytes[name_start].is_ascii_alphabetic() {
                i += 1; // a literal '<'
                continue;
            }
            push_text(&mut nodes, &stack, &html[text_start..i]);
            let name = lower[name_start..name_start + name_len].to_string();
            // Find the end of the tag, respecting quoted attribute values.
            let mut j = name_start + name_len;
            let mut quote: Option<u8> = None;
            while j < bytes.len() {
                let b = bytes[j];
                match quote {
                    Some(q) if b == q => quote = None,
                    Some(_) => {}
                    None if b == b'"' || b == b'\'' => quote = Some(b),
                    None if b == b'>' => break,
                    None => {}
                }
                j += 1;
            }
            let tag_body = &html[name_start + name_len..j.min(bytes.len())];
            i = (j + 1).min(bytes.len());
            text_start = i;
            if closing {
                if let Some(pos) = stack.iter().rposition(|&id| nodes[id].tag == name) {
                    if pos > 0 {
                        stack.truncate(pos);
                    }
                }
                continue;
            }
            let self_closing = tag_body.trim_end().ends_with('/');
            let attrs = parse_attrs(tag_body);
            implicit_close(&nodes, &mut stack, &name);
            let parent = *stack.last().unwrap();
            let id = nodes.len();
            nodes.push(Node { tag: name.clone(), attrs, text: String::new(), children: vec![], parent: Some(parent) });
            nodes[parent].children.push(id);
            let raw_drop = DROP_RAW.contains(&name.as_str());
            let raw_keep = KEEP_RAW.contains(&name.as_str());
            if (raw_drop || raw_keep) && !self_closing {
                let close = format!("</{name}");
                let end = lower[i..].find(&close).map(|p| i + p).unwrap_or(bytes.len());
                if raw_keep {
                    let tid = nodes.len();
                    nodes.push(Node { tag: String::new(), attrs: vec![], text: unescape(&html[i..end]), children: vec![], parent: Some(id) });
                    nodes[id].children.push(tid);
                }
                i = html[end..].find('>').map(|p| end + p + 1).unwrap_or(bytes.len());
                text_start = i;
                continue;
            }
            if !(self_closing || VOID.contains(&name.as_str())) {
                stack.push(id);
            }
        }
        push_text(&mut nodes, &stack, &html[text_start.min(bytes.len())..]);
        Dom { nodes }
    }

    /// All text under a node, whitespace collapsed.
    pub fn text_of(&self, id: usize) -> String {
        let mut out = String::new();
        self.collect_text(id, &mut out);
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn collect_text(&self, id: usize, out: &mut String) {
        let node = &self.nodes[id];
        if node.is_text() {
            out.push_str(&node.text);
            return;
        }
        if is_dropped_tag(&node.tag) {
            return;
        }
        for &c in &node.children {
            self.collect_text(c, out);
            if is_block(&self.nodes[c].tag) {
                out.push(' ');
            }
        }
    }

    fn text_len(&self, id: usize) -> usize {
        let node = &self.nodes[id];
        if node.is_text() {
            return node.text.split_whitespace().map(|w| w.chars().count() + 1).sum();
        }
        if is_dropped_tag(&node.tag) {
            return 0;
        }
        node.children.iter().map(|&c| self.text_len(c)).sum()
    }

    fn link_text_len(&self, id: usize) -> usize {
        let node = &self.nodes[id];
        if node.tag == "a" {
            return self.text_len(id);
        }
        node.children.iter().map(|&c| self.link_text_len(c)).sum()
    }

    fn find_all(&self, pred: impl Fn(&Node) -> bool) -> Vec<usize> {
        (0..self.nodes.len()).filter(|&i| pred(&self.nodes[i])).collect()
    }
}

fn parse_attrs(body: &str) -> Vec<(String, String)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r#"([A-Za-z_:][-A-Za-z0-9_:.]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?"#).unwrap()
    });
    re.captures_iter(body)
        .map(|c| {
            let value = c.get(2).or_else(|| c.get(3)).or_else(|| c.get(4)).map(|m| m.as_str()).unwrap_or("");
            (c[1].to_ascii_lowercase(), unescape(value))
        })
        .collect()
}

/// Close elements HTML closes implicitly (`<p>` inside `<p>`, a new `<li>`).
fn implicit_close(nodes: &[Node], stack: &mut Vec<usize>, name: &str) {
    let top = |stack: &Vec<usize>| nodes[*stack.last().unwrap()].tag.clone();
    match name {
        "p" | "li" | "option" | "dt" | "dd" => {
            let same: &[&str] = match name {
                "dt" | "dd" => &["dt", "dd"],
                other => {
                    if other == "p" {
                        &["p"]
                    } else if other == "li" {
                        &["li"]
                    } else {
                        &["option"]
                    }
                }
            };
            // A block start closes an open <p> too.
            if name != "p" && top(stack) == "p" {
                stack.pop();
            }
            if same.contains(&top(stack).as_str()) && stack.len() > 1 {
                stack.pop();
            }
        }
        "td" | "th" => {
            if matches!(top(stack).as_str(), "td" | "th") && stack.len() > 1 {
                stack.pop();
            }
        }
        "tr" => {
            while matches!(top(stack).as_str(), "td" | "th" | "tr") && stack.len() > 1 {
                stack.pop();
            }
        }
        _ if is_block(name) && top(stack) == "p" && stack.len() > 1 => {
            stack.pop();
        }
        _ => {}
    }
}

fn is_block(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div" | "section" | "article" | "main" | "header" | "footer" | "nav" | "aside" | "ul" | "ol" | "li"
            | "pre" | "table" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" | "h1" | "h2" | "h3" | "h4"
            | "h5" | "h6" | "blockquote" | "figure" | "figcaption" | "hr" | "br" | "dl" | "dt" | "dd" | "details"
            | "summary" | "form" | "fieldset" | "address" | "caption" | "body" | "html"
    )
}

fn is_dropped_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script" | "style" | "noscript" | "template" | "svg" | "canvas" | "iframe" | "object" | "head" | "button"
            | "select" | "input" | "dialog" | "math"
    )
}

// ── Readability ─────────────────────────────────────────────────────────

fn strong_negative() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(^|[\s_-])(nav|navbar|navigation|sidebar|side-bar|footer|cookie|cookies|consent|breadcrumbs?|advert|advertisement|ads|social|share|sharing|newsletter|popup|modal|skip-link|skiplink|masthead|site-header|toolbar|dropdown|noprint|printfooter|catlinks|editsection)($|[\s_-])").unwrap()
    })
}

fn weak_negative() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(^|[\s_-])(menu|related|comments?|banner|promo|subscribe|recommended|sponsor|widget|header|meta|tags|pagination|pager)($|[\s_-])").unwrap()
    })
}

fn positive() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(article|body|content|entry|main|page|post|text|blog|story|markdown|docs?|documentation|rustdoc|prose|readme)").unwrap()
    })
}

fn class_id(node: &Node) -> String {
    format!("{} {}", node.attr("class").unwrap_or(""), node.attr("id").unwrap_or(""))
}

fn is_hidden(node: &Node) -> bool {
    node.attr("hidden").is_some()
        || node.attr("aria-hidden") == Some("true")
        || node
            .attr("style")
            .map(|s| {
                let s = s.to_ascii_lowercase().replace(' ', "");
                s.contains("display:none") || s.contains("visibility:hidden")
            })
            .unwrap_or(false)
}

/// Elements removed from the chosen content, which has `whole` chars: chrome
/// by tag, hidden elements, and boilerplate by class/id. What holds most of
/// the content is the content, whatever its class says (`has-sidebar`).
fn is_boilerplate(dom: &Dom, id: usize, whole: usize) -> bool {
    let node = &dom.nodes[id];
    if node.is_text() {
        return false;
    }
    if matches!(node.tag.as_str(), "nav" | "aside" | "footer") || is_hidden(node) {
        return true;
    }
    if matches!(node.attr("role"), Some("navigation" | "banner" | "contentinfo" | "complementary" | "search")) {
        return true;
    }
    let most = || dom.text_len(id) * 2 > whole;
    if node.tag == "form" {
        return !most();
    }
    let ci = class_id(node);
    if ci.trim().is_empty() || matches!(node.tag.as_str(), "body" | "html" | "main" | "article" | "pre" | "code") {
        return false;
    }
    if strong_negative().is_match(&ci) {
        return !most();
    }
    if weak_negative().is_match(&ci) && !positive().is_match(&ci) {
        // Only when it looks like chrome: short or mostly links.
        let len = dom.text_len(id);
        let links = dom.link_text_len(id);
        return len < 400 || links * 2 > len;
    }
    false
}

/// Pick the node that holds the main content.
fn main_content(dom: &Dom) -> usize {
    let body = dom.find_all(|n| n.tag == "body").first().copied().unwrap_or(0);
    // Semantic containers first: the biggest <main>/<article>/role=main.
    let semantic = dom.find_all(|n| n.tag == "main" || n.tag == "article" || n.attr("role") == Some("main"));
    let best_semantic = semantic
        .iter()
        .copied()
        .filter(|&id| !is_hidden(&dom.nodes[id]))
        .max_by_key(|&id| (dom.text_len(id), std::cmp::Reverse(id)));
    let body_len = dom.text_len(body).max(1);
    if let Some(id) = best_semantic {
        let len = dom.text_len(id);
        if len >= 200 && len * 5 >= body_len {
            // A <main> wrapping several <article> cards stays the <main>.
            return id;
        }
    }
    // Readability scoring: paragraphs vote for their parent and grandparent.
    let mut scores: std::collections::HashMap<usize, f64> = std::collections::HashMap::new();
    for id in dom.find_all(|n| matches!(n.tag.as_str(), "p" | "pre" | "td" | "blockquote" | "li" | "dd")) {
        let text = dom.text_of(id);
        let len = text.chars().count();
        if len < 25 {
            continue;
        }
        let score = 1.0 + text.matches(',').count() as f64 + (len as f64 / 100.0).min(3.0);
        if let Some(parent) = dom.nodes[id].parent {
            *scores.entry(parent).or_insert_with(|| base_score(&dom.nodes[parent])) += score;
            if let Some(grand) = dom.nodes[parent].parent {
                *scores.entry(grand).or_insert_with(|| base_score(&dom.nodes[grand])) += score / 2.0;
            }
        }
    }
    let best = scores
        .iter()
        .filter(|(&id, _)| id != 0)
        .map(|(&id, &score)| {
            let len = dom.text_len(id).max(1) as f64;
            let density = dom.link_text_len(id) as f64 / len;
            (id, score * (1.0 - density))
        })
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal).then(b.0.cmp(&a.0)));
    match best {
        Some((id, score)) if score > 3.0 => {
            // Content split over siblings (one <div> per section) is held by
            // the parent: climb while the candidate holds under half of it.
            let mut id = id;
            while let Some(parent) = dom.nodes[id].parent {
                if parent == 0 || dom.nodes[parent].tag == "body" || dom.nodes[parent].tag == "html" {
                    break;
                }
                if dom.text_len(id) * 2 >= dom.text_len(parent) {
                    break;
                }
                let parent_score = scores.get(&parent).copied().unwrap_or(0.0);
                if parent_score < score * 0.6 {
                    break;
                }
                id = parent;
            }
            id
        }
        _ => body,
    }
}

fn base_score(node: &Node) -> f64 {
    let mut score = match node.tag.as_str() {
        "div" | "section" => 5.0,
        "pre" | "td" | "blockquote" => 3.0,
        "ol" | "ul" | "dl" | "form" => -3.0,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "th" => -5.0,
        _ => 0.0,
    };
    let ci = class_id(node);
    if !ci.trim().is_empty() {
        if strong_negative().is_match(&ci) || weak_negative().is_match(&ci) {
            score -= 25.0;
        }
        if positive().is_match(&ci) {
            score += 25.0;
        }
    }
    score
}

// ── Rendering ───────────────────────────────────────────────────────────

/// A heading of the extracted text, at a char offset into it.
#[derive(Debug, Clone, PartialEq)]
pub struct Heading {
    pub level: usize,
    pub text: String,
    pub offset: usize,
}

#[derive(Debug, Clone)]
pub struct Extracted {
    pub title: Option<String>,
    pub text: String,
    pub headings: Vec<Heading>,
    /// Chars of body text before extraction (for the footer).
    pub full_len: usize,
    /// The page runs scripts, whose content is not in `text`.
    pub scripted: bool,
}

struct Writer<'a> {
    out: String,
    chars: usize,
    headings: Vec<Heading>,
    base: Option<&'a reqwest::Url>,
    pending_space: bool,
}

impl<'a> Writer<'a> {
    fn push_raw(&mut self, s: &str) {
        self.chars += s.chars().count();
        self.out.push_str(s);
    }
    fn at_line_start(&self) -> bool {
        self.out.is_empty() || self.out.ends_with('\n')
    }
    fn text(&mut self, s: &str) {
        let mut first = true;
        for word in s.split_whitespace() {
            if (!first || self.pending_space || s.starts_with(char::is_whitespace))
                && !self.at_line_start()
                && !self.out.ends_with(' ')
                && !self.out.ends_with('(')
                && !self.out.ends_with('[')
            {
                self.push_raw(" ");
            }
            self.push_raw(word);
            first = false;
            self.pending_space = false;
        }
        if s.ends_with(char::is_whitespace) && !s.trim().is_empty() {
            self.pending_space = true;
        } else if s.trim().is_empty() && !s.is_empty() {
            self.pending_space = true;
        }
    }
    /// An inline element rendered as one unit (code span, link): spaced
    /// from the text before it only if the source had whitespace there.
    fn atom(&mut self, s: &str) {
        if self.pending_space && !self.at_line_start() && !self.out.ends_with(' ') {
            self.push_raw(" ");
        }
        self.push_raw(s);
        self.pending_space = false;
    }
    fn newline(&mut self) {
        while self.out.ends_with(' ') {
            self.out.pop();
            self.chars -= 1;
        }
        if !self.at_line_start() {
            self.push_raw("\n");
        }
        self.pending_space = false;
    }
    fn blank_line(&mut self) {
        self.newline();
        if !self.out.is_empty() && !self.out.ends_with("\n\n") {
            self.push_raw("\n");
        }
    }
}

/// Text of a node rendered inline (for headings, table cells, links).
fn inline_text(dom: &Dom, id: usize) -> String {
    dom.text_of(id)
}

fn render(dom: &Dom, id: usize, w: &mut Writer, list_depth: usize, skip: &dyn Fn(usize) -> bool) {
    let node = &dom.nodes[id];
    if node.is_text() {
        w.text(&node.text);
        return;
    }
    if is_dropped_tag(&node.tag) || skip(id) {
        return;
    }
    let tag = node.tag.as_str();
    match tag {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let text = inline_text(dom, id);
            if text.is_empty() {
                return;
            }
            let level = (tag.as_bytes()[1] - b'0') as usize;
            w.blank_line();
            w.headings.push(Heading { level, text: text.clone(), offset: w.chars });
            w.push_raw(&format!("{} {}", "#".repeat(level), text));
            w.blank_line();
        }
        "p" | "div" | "section" | "article" | "main" | "header" | "figure" | "figcaption" | "details" | "summary"
        | "address" | "caption" | "fieldset" | "dl" | "body" | "html" => {
            w.blank_line();
            for &c in &node.children {
                render(dom, c, w, list_depth, skip);
            }
            w.blank_line();
        }
        "blockquote" => {
            w.blank_line();
            if holds_listing(dom, id) {
                for &c in &node.children {
                    render(dom, c, w, list_depth, skip);
                }
            } else {
                let text = dom.text_of(id);
                if !text.is_empty() {
                    w.push_raw(&format!("> {text}"));
                }
            }
            w.blank_line();
        }
        "ul" | "ol" => {
            if list_depth == 0 {
                w.blank_line();
            } else {
                w.newline();
            }
            let mut n = 0;
            for &c in &node.children {
                if dom.nodes[c].tag == "li" {
                    n += 1;
                    w.newline();
                    let marker = if tag == "ol" { format!("{n}. ") } else { "- ".to_string() };
                    w.push_raw(&format!("{}{}", "  ".repeat(list_depth), marker));
                    for &gc in &dom.nodes[c].children {
                        render(dom, gc, w, list_depth + 1, skip);
                    }
                } else {
                    render(dom, c, w, list_depth + 1, skip);
                }
            }
            if list_depth == 0 {
                w.blank_line();
            } else {
                w.newline();
            }
        }
        "li" | "dt" | "dd" => {
            w.newline();
            if tag == "li" {
                w.push_raw(&format!("{}- ", "  ".repeat(list_depth)));
            }
            for &c in &node.children {
                render(dom, c, w, list_depth + 1, skip);
            }
            w.newline();
        }
        "pre" => {
            let mut raw = String::new();
            raw_text(dom, id, &mut raw);
            let lang = code_language(dom, id);
            w.blank_line();
            w.push_raw(&format!("```{lang}\n{}\n```", raw.trim_matches('\n')));
            w.blank_line();
        }
        "code" if is_listing(dom, id) => {
            let mut raw = String::new();
            raw_text(dom, id, &mut raw);
            w.blank_line();
            w.push_raw(&format!("```{}\n{}\n```", code_language(dom, id), raw.trim_matches('\n')));
            w.blank_line();
        }
        "code" | "kbd" | "samp" | "tt" => {
            let text = dom.text_of(id);
            if !text.is_empty() {
                w.atom(&format!("`{text}`"));
            }
        }
        "a" => {
            let text = inline_text(dom, id);
            let href = node.attr("href").unwrap_or("").trim();
            let target = if href.is_empty() || href.starts_with('#') || href.starts_with("javascript:") {
                None
            } else if href.starts_with("http://") || href.starts_with("https://") {
                Some(href.to_string())
            } else {
                w.base.and_then(|b| b.join(href).ok()).map(|u| u.to_string())
            };
            match target {
                Some(url) if !text.is_empty() => {
                    w.atom(&format!("[{text}]({url})"));
                }
                _ => {
                    for &c in &node.children {
                        render(dom, c, w, list_depth, skip);
                    }
                }
            }
        }
        "br" => w.newline(),
        "hr" => {
            w.blank_line();
            w.push_raw("---");
            w.blank_line();
        }
        "img" => {}
        "table" => render_table(dom, id, w, skip),
        _ => {
            for &c in &node.children {
                render(dom, c, w, list_depth, skip);
            }
        }
    }
}

/// Code of several lines, whose line breaks matter: a `pre`, or a `code`
/// that a page's style shows like one.
fn is_listing(dom: &Dom, id: usize) -> bool {
    let tag = dom.nodes[id].tag.as_str();
    tag == "pre" || tag == "code" && {
        let mut raw = String::new();
        raw_text(dom, id, &mut raw);
        raw.lines().filter(|l| !l.trim().is_empty()).count() > 2
    }
}

fn holds_listing(dom: &Dom, id: usize) -> bool {
    dom.nodes[id].children.iter().any(|&c| is_listing(dom, c) || holds_listing(dom, c))
}

fn raw_text(dom: &Dom, id: usize, out: &mut String) {
    let node = &dom.nodes[id];
    if node.is_text() {
        out.push_str(&node.text);
        return;
    }
    // A listing may keep each line in an element of its own.
    if node.tag == "br" || matches!(node.tag.as_str(), "div" | "p" | "li" | "tr") && !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    for &c in &node.children {
        raw_text(dom, c, out);
    }
}

fn code_language(dom: &Dom, id: usize) -> String {
    let mut ids = vec![id];
    ids.extend(dom.nodes[id].children.iter().copied());
    for i in ids {
        if let Some(class) = dom.nodes[i].attr("class") {
            for part in class.split_whitespace() {
                if let Some(lang) = part.strip_prefix("language-").or_else(|| part.strip_prefix("lang-")) {
                    return lang.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '#').collect();
                }
            }
        }
    }
    String::new()
}

fn render_table(dom: &Dom, id: usize, w: &mut Writer, skip: &dyn Fn(usize) -> bool) {
    // A table that only sets line numbers beside a listing is no table.
    if holds_listing(dom, id) {
        for &c in &dom.nodes[id].children {
            listing_cells(dom, c, w, skip);
        }
        return;
    }
    let mut rows: Vec<(Vec<String>, bool)> = Vec::new();
    let mut stack = vec![id];
    let mut trs = Vec::new();
    while let Some(n) = stack.pop() {
        for &c in dom.nodes[n].children.iter().rev() {
            let tag = dom.nodes[c].tag.as_str();
            if tag == "tr" {
                trs.push(c);
            } else if matches!(tag, "thead" | "tbody" | "tfoot") {
                stack.push(c);
            }
        }
    }
    // `stack` traversal reversed sections; restore document order.
    trs.sort();
    for tr in trs {
        if skip(tr) {
            continue;
        }
        let mut cells = Vec::new();
        let mut header = false;
        for &c in &dom.nodes[tr].children {
            let tag = dom.nodes[c].tag.as_str();
            if tag == "td" || tag == "th" {
                header |= tag == "th";
                cells.push(dom.text_of(c).replace('|', "\\|"));
            }
        }
        if !cells.is_empty() {
            rows.push((cells, header));
        }
    }
    if rows.is_empty() {
        return;
    }
    w.blank_line();
    for (i, (cells, header)) in rows.iter().enumerate() {
        w.push_raw(&format!("| {} |\n", cells.join(" | ")));
        if i == 0 && *header {
            w.push_raw(&format!("|{}\n", " --- |".repeat(cells.len())));
        }
    }
    w.blank_line();
}

fn listing_cells(dom: &Dom, id: usize, w: &mut Writer, skip: &dyn Fn(usize) -> bool) {
    let node = &dom.nodes[id];
    if !matches!(node.tag.as_str(), "td" | "th") {
        return node.children.iter().for_each(|&c| listing_cells(dom, c, w, skip));
    }
    if dom.text_of(id).chars().any(|c| !c.is_ascii_digit() && !c.is_whitespace()) {
        w.newline();
        node.children.iter().for_each(|&c| render(dom, c, w, 0, skip));
        w.newline();
    }
}

fn finish(text: String) -> String {
    let mut out = String::new();
    let mut blank = 0;
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            blank += 1;
            if blank == 1 && !out.is_empty() {
                out.push('\n');
            }
        } else {
            blank = 0;
            out.push_str(line);
            out.push('\n');
        }
    }
    out.trim().to_string()
}

/// Extract readable text from an HTML page. With `raw`, the whole body is
/// rendered (no main-content selection, no boilerplate removal).
pub fn extract(html: &str, base: Option<&reqwest::Url>, raw: bool) -> Extracted {
    let dom = Dom::parse(html);
    let title = dom
        .find_all(|n| n.tag == "title")
        .first()
        .map(|&id| dom.text_of(id))
        .filter(|t| !t.is_empty())
        .or_else(|| dom.find_all(|n| n.tag == "h1").first().map(|&id| dom.text_of(id)).filter(|t| !t.is_empty()));
    let body = dom.find_all(|n| n.tag == "body").first().copied().unwrap_or(0);
    let full_len = dom.text_len(body);
    let root = if raw { body } else { main_content(&dom) };
    let mut w = Writer { out: String::new(), chars: 0, headings: Vec::new(), base, pending_space: false };
    let whole = dom.text_len(root);
    let skip = |id: usize| !raw && id != root && is_boilerplate(&dom, id, whole);
    render(&dom, root, &mut w, 0, &skip);
    // Heading offsets were counted in the raw writer; `finish` only drops
    // blank-line runs and trailing spaces, so recompute them on the result.
    let text = finish(w.out);
    let headings = relocate_headings(&text, &w.headings);
    let scripted = !dom.find_all(|n| n.tag == "script" && !n.attr("type").is_some_and(|t| t.contains("json"))).is_empty();
    Extracted { title, text, headings, full_len, scripted }
}

/// Find each heading's char offset in the final text, in order.
fn relocate_headings(text: &str, headings: &[Heading]) -> Vec<Heading> {
    let mut out = Vec::new();
    let mut from_byte = 0usize;
    for h in headings {
        let marker = format!("{} {}", "#".repeat(h.level), h.text);
        if let Some(pos) = text[from_byte..].find(&marker) {
            let byte = from_byte + pos;
            out.push(Heading { level: h.level, text: h.text.clone(), offset: text[..byte].chars().count() });
            from_byte = byte + marker.len();
        }
    }
    out
}

/// Whole-page text with tags removed (used for search snippets and feeds).
pub fn strip_html(input: &str) -> String {
    let dom = Dom::parse(input);
    let mut w = Writer { out: String::new(), chars: 0, headings: Vec::new(), base: None, pending_space: false };
    render_plain(&dom, 0, &mut w);
    finish(w.out)
}

fn render_plain(dom: &Dom, id: usize, w: &mut Writer) {
    let node = &dom.nodes[id];
    if node.is_text() {
        w.text(&node.text);
        return;
    }
    if is_dropped_tag(&node.tag) {
        return;
    }
    let block = is_block(&node.tag);
    if block {
        w.newline();
    }
    for &c in &node.children {
        render_plain(dom, c, w);
    }
    if block {
        w.newline();
    }
}

/// The page's `<title>` text, if any.
pub fn title_of(html: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap());
    re.captures(html)
        .map(|c| unescape(&c[1]).split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|t| !t.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARTICLE_PAGE: &str = r#"<!DOCTYPE html><html><head><title>Async in depth | Tokio</title>
<style>body{}</style><script>var x = "<p>not text</p>";</script></head>
<body>
<header class="site-header"><a href="/">Home</a> <a href="/blog">Blog</a></header>
<nav class="sidebar"><ul><li><a href="/a">Intro</a></li><li><a href="/b">Tutorial</a></li></ul></nav>
<div id="cookie-banner">We use cookies. Accept?</div>
<main><article class="docs-content">
<h1>Async in depth</h1>
<p>At this point, we have completed a fairly comprehensive tour of asynchronous Rust and Tokio. Now we will dig deeper.</p>
<h2>Futures</h2>
<p>As a quick review, let's take a very basic asynchronous function, nothing special compared to what the tutorial has covered so far.</p>
<pre><code class="language-rust">async fn my_async_fn() {
    println!("hello from async");
}</code></pre>
<p>See <a href="/tokio/tutorial/select">the select chapter</a> and <code>tokio::spawn</code> for more &amp; better.</p>
<ul><li>First point is here<li>Second point</ul>
<table><tr><th>Name</th><th>Kind</th></tr><tr><td>spawn</td><td>fn</td></tr></table>
<div class="share-buttons"><a href="https://twitter.com/x">Tweet</a></div>
</article></main>
<footer>Copyright 2026 Tokio contributors</footer>
</body></html>"#;

    #[test]
    fn code_keeps_its_lines_wherever_a_page_puts_it() {
        let read = |html: &str| extract(html, None, true).text;
        let program = "```\nfloat f(vec2 p) {\n    return p.x;\n}\n```";
        assert_eq!(read("<p>So:</p><code>float f(vec2 p) {\n    <span>return</span> p.x;\n}</code>"), format!("So:\n\n{program}"));
        assert_eq!(read("<table><tr><td><pre>1\n2\n3</pre></td><td><pre>float f(vec2 p) {<br>    return p.x;<br>}</pre></td></tr></table>"), program);
        assert_eq!(read("<pre><div>float f(vec2 p) {</div><div>    return p.x;</div><div>}</div></pre>"), program);
        assert_eq!(read("<blockquote><pre>float f(vec2 p) {\n    return p.x;\n}</pre></blockquote>"), program);
        assert_eq!(read("<p>Call <code>a\nb</code> now</p>"), "Call `a b` now");
        assert_eq!(read("<table><tr><th>a</th></tr><tr><td><code>b</code></td></tr></table>"), "| a |\n| --- |\n| b |");
    }

    #[test]
    fn extracts_main_content_without_chrome() {
        let base = reqwest::Url::parse("https://tokio.rs/tokio/tutorial/async").unwrap();
        let page = extract(ARTICLE_PAGE, Some(&base), false);
        assert_eq!(page.title.as_deref(), Some("Async in depth | Tokio"));
        let t = &page.text;
        assert!(t.starts_with("# Async in depth"), "{t}");
        assert!(t.contains("## Futures"));
        assert!(t.contains("```rust\nasync fn my_async_fn() {\n    println!(\"hello from async\");\n}\n```"), "{t}");
        assert!(t.contains("[the select chapter](https://tokio.rs/tokio/tutorial/select)"), "{t}");
        assert!(t.contains("`tokio::spawn` for more & better."), "{t}");
        assert!(t.contains("- First point is here\n- Second point"), "{t}");
        assert!(t.contains("| Name | Kind |\n| --- | --- |\n| spawn | fn |"), "{t}");
        for chrome in ["Home", "Tutorial", "cookies", "Copyright", "Tweet", "not text", "body{}"] {
            assert!(!t.contains(chrome), "{chrome} leaked: {t}");
        }
        assert_eq!(page.headings.len(), 2);
        assert_eq!(page.headings[0].offset, 0);
        let futures = &page.headings[1];
        assert_eq!(futures.text, "Futures");
        assert!(t.chars().skip(futures.offset).collect::<String>().starts_with("## Futures"));
    }

    #[test]
    fn scores_div_soup_without_semantic_tags() {
        let filler = "This paragraph explains the configuration option in detail, with examples, caveats, and history. ";
        let html = format!(
            r#"<html><body><div id="menu"><a href="/1">One</a> <a href="/2">Two</a> <a href="/3">Three</a></div>
<div class="wrapper"><div class="post-body"><p>{filler}</p><p>{filler}</p><p>{filler}</p></div>
<div class="related-links"><a href="/x">Related one</a><a href="/y">Related two</a></div></div>
<div class="footer-links"><a href="/about">About us</a></div></body></html>"#
        );
        let page = extract(&html, None, false);
        assert!(page.text.contains("configuration option"));
        assert!(!page.text.contains("About us"));
        assert!(!page.text.contains("Related one"));
        assert!(!page.text.contains("Three"));
        let raw = extract(&html, None, true);
        assert!(raw.text.contains("About us") && raw.text.contains("Three"));
        assert!(raw.full_len >= page.text.len() / 2);
    }

    #[test]
    fn what_holds_the_page_is_kept_whatever_its_class_says() {
        let text = "The months of the year in their order, each with its days. ".repeat(6);
        let page = |open: &str, close: &str| extract(&format!("<html><body><article class=layout>{open}<h2>Months</h2><p>{text}</p>{close}<div class=\"sidebar\">Other calendars</div></article></body></html>"), None, false).text;
        for (open, close) in [("<div class=\"content has-sidebar-right\">", "</div>"), ("<form action=\"/x\">", "</form>")] {
            let got = page(open, close);
            assert!(got.contains("## Months") && got.contains("in their order") && !got.contains("Other calendars"), "{open}: {got}");
        }
    }

    #[test]
    fn letters_written_by_name_are_read_in_every_language() {
        assert_eq!(unescape("Versi&oacute;n fran&ccedil;aise f&uuml;r &Aring;se, 5&nbsp;&euro; &sup2; &alpha;&ang;"), "Versión française für Åse, 5 € ² α∠");
    }

    #[test]
    fn unescape_is_single_pass_and_handles_numeric() {
        assert_eq!(unescape("&amp;lt; &lt;b&gt; &#8217; &#x27; &mdash; &bogus;"), "&lt; <b> ’ ' — &bogus;");
    }

    #[test]
    fn strip_html_keeps_text_and_drops_scripts() {
        let text = strip_html("<html><head><style>x{}</style><script>alert(1)</script></head><body><h1>Hello &amp; bye</h1><p>One <b>two</b></p></body></html>");
        assert!(text.contains("Hello & bye"));
        assert!(text.contains("One two"));
        assert!(!text.contains("alert"));
        assert_eq!(strip_html("a < b and <b>c</b>"), "a < b and c");
    }

    #[test]
    fn tolerates_broken_markup() {
        let page = extract("<div><p>unclosed <b>bold <i>both</div><p>after</p></span></div>", None, true);
        assert!(page.text.contains("unclosed bold both"), "{}", page.text);
        assert!(page.text.contains("after"));
        let page = extract("<p>Use <code>a</code>, then <a href=\"https://x.example/b\">b</a>.<code>c</code></p>", None, true);
        assert_eq!(page.text, "Use `a`, then [b](https://x.example/b).`c`");
        let page = extract("<p a='1>2' b=\"x\">quoted &gt; attr</p><!-- <p>comment</p> -->", None, true);
        assert_eq!(page.text, "quoted > attr");
    }
}
