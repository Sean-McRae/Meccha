//! XML as a stream of tags and as a tree. Names in the tree have no prefix
//! (`a:off` and `p:off` are both `off`); attributes keep theirs.

pub enum Xml<'a> {
    Open(&'a str, &'a str),
    /// A self-closing tag.
    Empty(&'a str, &'a str),
    Close(&'a str),
    Text(String),
}

/// Where a tag that begins at the start of `text` ends: a `>` inside an
/// attribute's quotes is not its end.
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in text.bytes().enumerate() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(c),
            (None, b'>') => return Some(i),
            _ => {}
        }
    }
    None
}

/// Walk XML: tags (name, raw attributes) and entity-decoded text.
pub fn scan_xml(xml: &str, mut on: impl FnMut(Xml)) {
    let mut rest = xml;
    while !rest.is_empty() {
        match rest.find('<') {
            Some(0) => {
                if rest.starts_with("<!--") {
                    rest = rest.find("-->").map(|i| &rest[i + 3..]).unwrap_or("");
                    continue;
                }
                if rest.starts_with("<![CDATA[") {
                    let end = rest.find("]]>").unwrap_or(rest.len());
                    on(Xml::Text(rest[9..end].to_string()));
                    rest = rest.get(end + 3..).unwrap_or("");
                    continue;
                }
                let Some(end) = tag_end(rest).or_else(|| rest.find('>')) else { break };
                let tag = &rest[1..end];
                rest = &rest[end + 1..];
                if tag.starts_with('?') || tag.starts_with('!') {
                    continue;
                }
                if let Some(name) = tag.strip_prefix('/') {
                    on(Xml::Close(name.trim()));
                    continue;
                }
                let (body, empty) = match tag.strip_suffix('/') {
                    Some(b) => (b, true),
                    None => (tag, false),
                };
                let (name, attrs) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
                on(if empty { Xml::Empty(name, attrs) } else { Xml::Open(name, attrs) });
            }
            Some(i) => {
                on(Xml::Text(unescape(&rest[..i])));
                rest = &rest[i..];
            }
            None => {
                on(Xml::Text(unescape(rest)));
                break;
            }
        }
    }
}

pub fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|&e| e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let ch = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn attr<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let mut rest = attrs;
    while let Some(i) = rest.find(key) {
        let before_ok = i == 0 || rest[..i].ends_with(char::is_whitespace);
        let after = rest[i + key.len()..].trim_start();
        if before_ok {
            if let Some(value) = after.strip_prefix('=') {
                let value = value.trim_start();
                let quote = value.chars().next()?;
                if quote == '"' || quote == '\'' {
                    let body = &value[1..];
                    return body.find(quote).map(|e| &body[..e]);
                }
            }
        }
        rest = &rest[i + key.len()..];
    }
    None
}

pub fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// One element. A piece of text is an element without a name.
#[derive(Debug, Clone, Default)]
pub struct El {
    pub name: String,
    pub text: String,
    attrs: Vec<(String, String)>,
    pub kids: Vec<El>,
}

/// Deeper than any document nests; a file that goes on is not one.
const DEEPEST: usize = 200;

impl El {
    pub fn parse(xml: &str) -> El {
        let mut open = vec![El::default()];
        let mut too_deep = 0usize;
        let close = |open: &mut Vec<El>| {
            if open.len() > 1 {
                let done = open.pop().unwrap();
                let into = open.last_mut().unwrap();
                // Newer drawing beside an older stand-in: the newer one.
                if done.name == "AlternateContent" {
                    let first = done.kids.into_iter().find(|k| k.name == "Choice" || k.name == "Fallback");
                    into.kids.extend(first.map(|c| c.kids).unwrap_or_default());
                } else {
                    into.kids.push(done);
                }
            }
        };
        scan_xml(xml, |ev| match ev {
            Xml::Open(name, attrs) if open.len() < DEEPEST => open.push(El::new(name, attrs)),
            Xml::Open(..) => too_deep += 1,
            Xml::Empty(name, attrs) => open.last_mut().unwrap().kids.push(El::new(name, attrs)),
            Xml::Close(_) if too_deep > 0 => too_deep -= 1,
            Xml::Close(_) => close(&mut open),
            Xml::Text(text) => open.last_mut().unwrap().kids.push(El { text, ..El::default() }),
        });
        while open.len() > 1 {
            close(&mut open);
        }
        let mut root = open.pop().unwrap();
        match root.kids.iter().position(|k| !k.name.is_empty()) {
            Some(i) => root.kids.swap_remove(i),
            None => root,
        }
    }

    fn new(name: &str, attrs: &str) -> El {
        let mut list = Vec::new();
        let mut rest = attrs;
        while let Some(eq) = rest.find('=') {
            let key = rest[..eq].trim().to_string();
            let value = rest[eq + 1..].trim_start();
            let Some(quote) = value.chars().next().filter(|q| *q == '"' || *q == '\'') else { break };
            let Some(end) = value[1..].find(quote) else { break };
            list.push((key, unescape(&value[1..=end])));
            rest = &value[end + 2..];
        }
        El { name: local(name).to_string(), attrs: list, ..El::default() }
    }

    /// An attribute, by its name as written or without its prefix.
    pub fn get(&self, key: &str) -> Option<&str> {
        let by = |f: &dyn Fn(&str) -> bool| self.attrs.iter().find(|(k, _)| f(k)).map(|(_, v)| v.as_str());
        by(&|k| k == key).or_else(|| by(&|k| k.contains(':') && local(k) == local(key)))
    }

    pub fn num(&self, key: &str) -> Option<f64> {
        self.get(key)?.trim().trim_end_matches('%').parse().ok().filter(|n: &f64| n.is_finite())
    }

    /// A switch such as `b="1"`; there without a value it is on.
    pub fn on(&self, key: &str) -> Option<bool> {
        self.get(key).map(|v| !matches!(v, "0" | "false" | "off" | "none"))
    }

    pub fn child(&self, name: &str) -> Option<&El> {
        self.kids.iter().find(|k| k.name == name)
    }

    /// The element at a path of names, each the first of its kind.
    pub fn at(&self, path: &str) -> Option<&El> {
        path.split('/').try_fold(self, |el, name| el.child(name))
    }

    pub fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a El> + 'a {
        self.kids.iter().filter(move |k| k.name == name)
    }

    /// The first element of this name anywhere below.
    pub fn find(&self, name: &str) -> Option<&El> {
        self.kids.iter().find_map(|k| if k.name == name { Some(k) } else { k.find(name) })
    }

    /// Every element of this name anywhere below, in order.
    pub fn all<'a>(&'a self, name: &str, out: &mut Vec<&'a El>) {
        for k in &self.kids {
            if k.name == name {
                out.push(k);
            }
            k.all(name, out);
        }
    }

    pub fn every(&self, name: &str) -> Vec<&El> {
        let mut out = Vec::new();
        self.all(name, &mut out);
        out
    }

    /// The text below, as it stands.
    pub fn words(&self) -> String {
        if self.name.is_empty() {
            return self.text.clone();
        }
        self.kids.iter().map(El::words).collect()
    }
}

/// Text for a page.
pub fn html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if (c as u32) < 32 && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_has_names_without_prefix_and_takes_the_newer_drawing() {
        let xml = r#"<?xml version="1.0"?><p:a xmlns:r="x" r:id="rId3" note="a > b &amp; c"><mc:AlternateContent><mc:Choice><a:new w="5"/></mc:Choice><mc:Fallback><a:old/></mc:Fallback></mc:AlternateContent><a:t>one &lt; two</a:t></p:a>"#;
        let el = El::parse(xml);
        assert_eq!((el.name.as_str(), el.get("r:id"), el.get("id"), el.get("note")), ("a", Some("rId3"), Some("rId3"), Some("a > b & c")));
        assert_eq!(el.at("new").unwrap().num("w"), Some(5.0));
        assert!(el.find("old").is_none());
        assert_eq!(el.words(), "one < two");
        assert_eq!(html("<b> & \"c\""), "&lt;b&gt; &amp; &quot;c&quot;");
    }

    #[test]
    fn a_broken_or_endless_file_gives_what_it_has() {
        assert_eq!(El::parse("<a><b>x").at("b").unwrap().words(), "x");
        let deep = "<a>".repeat(5000);
        assert_eq!(El::parse(&deep).name, "a");
        assert_eq!(El::parse("").name, "");
    }
}
