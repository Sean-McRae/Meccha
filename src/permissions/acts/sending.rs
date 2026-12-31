//! What goes out, to whom and where: a yes to working on a site or in a
//! program is none to sending there. That is asked for by itself, once for
//! every place, and somebody else to send to is another place.

use super::{plain, whom::{each, known, shown}, POSTS};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One thing a call sends.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sending {
    /// The site or the program.
    pub place: String,
    /// Who gets it, where that can be read.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub to: String,
    /// Somebody gets it, and it cannot be read who.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unsure: bool,
    /// What the page or the window is called then: a chat's often says it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// All that is written there, up to [`WHOLE`] characters.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub what: String,
    /// `what` is only the beginning of it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

/// So much of a text is handed on to whoever is asked. A part is never
/// handed on as if it were all.
const WHOLE: usize = 100_000;

/// A field that only looks for something.
const SEEKS: &[&str] = &["search", "searching", "find", "filter", "query", "suche", "suchen", "suchbegriff", "filtern", "rechercher", "recherche", "filtrer", "buscar", "búsqueda", "filtrar", "cerca", "ricerca", "filtra", "zoeken", "pesquisar", "搜索", "查找", "検索", "검색"];

/// A field that holds who gets it.
const RECEIVES: &[&str] = &["to", "cc", "bcc", "recipient", "recipients", "an", "empfänger", "kopie", "blindkopie", "à", "destinataire", "destinataires", "copie", "cci", "cco", "ccn", "para", "destinatario", "destinatarios", "a", "destinatari", "aan", "ontvanger", "ontvangers", "收件人", "抄送", "宛先", "받는", "사람"];

/// These too, whatever else their name says of what is to be written there.
const SURELY: &[&str] = &["cc", "bcc", "recipient", "recipients", "empfänger", "destinataire", "destinataires", "destinatario", "destinatarios", "destinatari", "ontvanger", "ontvangers"];
const KINDS: &[&str] = &["email", "e", "mail", "address", "addresses", "adresse", "adressen", "name", "names", "add"];

/// How a control begins that sends to somebody; the others put it up for
/// whoever comes by.
const TO_SOMEBODY: &[&str] = &["send", "sends", "reply", "senden", "jetzt senden", "absenden", "abschicken", "antworten", "envoyer", "enviar", "invia", "verzenden", "versturen", "发送", "送信", "보내기"];

/// These also open the box to write in: the one that sends comes after.
const OPENS: &[&str] = &["reply", "reply all", "comment", "add comment", "antworten"];

/// What stands before the name in a field that says whom one writes to.
const WRITES_TO: &[&str] = &[" to ", "nachricht an ", "message à ", "mensaje para ", "mensaje a ", "mensagem para ", "messaggio a ", "bericht aan "];

/// Words that are no name.
const NOBODY: &[&str] = &["body", "text", "here", "subject", "field", "input", "box", "content", "contents", "optional", "required", "hier", "eingeben", "editor", "area", "you", "us", "send", "history", "list", "the", "a", "your"];

fn is_word(all: &[&str], name: &str) -> bool {
    name.split(' ').any(|w| all.contains(&w)) || all.iter().any(|w| !w.is_ascii() && !w.chars().any(char::is_lowercase) && name.contains(w))
}

/// Whether a field of this name only looks for something.
pub(super) fn seeks(field: &str) -> bool {
    is_word(SEEKS, &plain(field))
}

fn writes(role: &str) -> bool {
    matches!(role, "textbox" | "searchbox" | "text box" | "document")
}

/// Whether "Submit" and the like only starts a search: it says so, or all
/// that is written in its form is looked for. `near`: what stands before it,
/// the nearest first, by role and name.
fn sought(name: &str, near: &[(&str, &str)]) -> bool {
    let mut fields = near.iter().take_while(|(role, _)| !role.contains("button") && *role != "link").filter(|(role, _)| writes(role)).peekable();
    let form = fields.peek().is_some() && fields.all(|(role, name)| *role == "searchbox" || seeks(name));
    // "Send" beside a search field sends something else.
    seeks(name) || form && !to_somebody(name)
}

/// Whether a control that is called like one that sends sends nothing: it
/// starts a search, or it only opens the box to write in.
pub fn sends_nothing(name: &str, near: &[(&str, &str)], fields: &[(String, String)]) -> bool {
    let opens = OPENS.contains(&plain(name).as_str());
    let to_write_in = || near.iter().any(|(role, name)| writes(role) && !seeks(name));
    let written = || fields.iter().any(|(name, value)| !value.trim().is_empty() && !seeks(name));
    sought(name, near) || opens && !to_write_in() && !written()
}

fn to_somebody(name: &str) -> bool {
    let name = plain(name);
    TO_SOMEBODY.iter().any(|w| name.strip_prefix(w).is_some_and(|rest| rest.is_empty() || rest.starts_with(' ') || !w.is_ascii()))
}

fn receives(field: &str) -> bool {
    let name = plain(field);
    let sure = name.split(' ').any(|w| SURELY.contains(&w));
    !name.is_empty() && name.split(' ').all(|w| RECEIVES.contains(&w) || sure && KINDS.contains(&w))
}

/// Recipients that stand in a field as pieces of their own: its name, those,
/// and what is typed beside them where the field's text holds both.
pub type Pieces = (String, String, Option<String>);

/// The text of such fields without the pieces.
pub fn typed_beside(fields: &mut [(String, String)], pieces: &[Pieces]) {
    for (name, _, typed) in pieces.iter().filter(|(name, ..)| receives(name)) {
        if let (Some(typed), Some(had)) = (typed, fields.iter_mut().find(|(n, _)| n == name)) {
            had.1 = typed.clone();
        }
    }
}

/// The pieces, put to what is typed.
pub fn put_pieces(fields: &mut Vec<(String, String)>, pieces: &[Pieces]) {
    fields.extend(pieces.iter().filter(|(name, text, _)| receives(name) && !text.trim().is_empty()).map(|(name, text, _)| (name.clone(), text.clone())));
}

fn cap(text: &str, most: usize) -> String {
    crate::pilot::page::cap(&text.split_whitespace().collect::<Vec<_>>().join(" "), most)
}

/// "Message Anna", "Type a message to #general": the name in it.
fn whom(field: &str) -> Option<String> {
    let field = field.split_whitespace().collect::<Vec<_>>().join(" ");
    let low = field.to_lowercase();
    // In small letters a word may be longer or shorter: then only those fit.
    let from = |at: usize| if low.len() == field.len() { field.get(at..) } else { low.get(at..) };
    let rest = WRITES_TO.iter().find_map(|w| from(low.find(w)? + w.len())).or_else(|| low.starts_with("message ").then(|| from("message ".len())).flatten())?;
    let name = rest.trim_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '…' | ':' | '*' | '(' | ')' | '"'));
    let said = plain(name);
    (!said.is_empty() && !said.split(' ').all(|w| NOBODY.contains(&w))).then(|| name.to_string())
}

/// A title without the program's or the site's own name, and without what
/// counts up in it: "(2) Anna Smith | Chatter" is Anna Smith's.
fn titled(title: &str, place: &str) -> String {
    let place = plain(place);
    let mut text = title.to_string();
    for sign in [" - ", " – ", " — ", " | ", " · ", " • "] {
        text = text.replace(sign, "\n");
    }
    let parts = text.split('\n').map(|part| {
        let counts = |w: &&str| w.starts_with(['(', '[']) && !w.chars().any(char::is_alphabetic);
        let words = part.split_whitespace().filter(|w| !counts(w)).map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '#' | '@'))).filter(|w| w.chars().any(char::is_alphanumeric));
        words.collect::<Vec<_>>().join(" ")
    });
    let own = |part: &String| plain(part).split(' ').all(|w| place.split(' ').any(|p| p == w));
    parts.filter(|p| !p.is_empty() && !own(p)).collect::<Vec<_>>().join(" – ")
}

/// What the control called `name` sends from a page or window called `title`
/// at `place`. `near` as in [`sought`]; `fields`: what is written there, by
/// the fields' names.
pub fn sending(name: &str, place: &str, title: &str, near: &[(&str, &str)], fields: &[(String, String)]) -> Sending {
    let filled = || fields.iter().filter(|(_, value)| !value.trim().is_empty());
    // All of them, each once: they are compared by this.
    let mut to: Vec<String> = Vec::new();
    filled().filter(|(name, _)| receives(name)).flat_map(|(_, value)| each(value)).for_each(|one| if !to.iter().any(|had| known(had) == known(&one)) { to.push(one) });
    let mut out = Sending { place: place.into(), to: to.join(", "), ..Sending::default() };
    let written: Vec<&str> = filled().filter(|(name, _)| !receives(name) && !seeks(name)).map(|(_, value)| value.trim()).collect();
    let written = written.join(" · ");
    let mut text = written.chars();
    out.what = text.by_ref().take(WHOLE).collect();
    out.cut = text.next().is_some();
    if out.to.is_empty() && (name.is_empty() || to_somebody(name)) {
        // The field it is written in may say it, else perhaps the title.
        match near.iter().find(|(role, _)| writes(role)).and_then(|(_, field)| whom(field)) {
            Some(name) => out.to = name,
            None => (out.unsure, out.title) = (true, titled(title, place)),
        }
    }
    out
}

impl Sending {
    /// By which it is told whether this goes where an earlier one went.
    pub fn whom(&self) -> String {
        match (self.to.is_empty(), self.unsure, self.title.is_empty()) {
            (false, ..) => self.to.clone(),
            (true, true, false) => format!("“{}”", self.title),
            (true, true, true) => "?".into(),
            _ => String::new(),
        }
    }

    /// What is sent, to whom and where, for whoever is asked.
    pub fn sentence(&self) -> String {
        let place = crate::tools::browser::site_name(&self.place);
        let place = if place.is_empty() { "a place Meccha does not know".to_string() } else { place.to_string() };
        let at = if place.contains('.') || place.contains(':') { "on" } else { "in" };
        let what = if self.what.is_empty() { String::new() } else { format!(": “{}”", cap(&self.what, 200)) };
        match (self.to.is_empty(), self.unsure, self.title.is_empty()) {
            // A web hook: whose it is stands in its path.
            (false, ..) if self.to.starts_with('/') => format!("Sends to {place}{}{what}", self.to),
            (false, ..) => format!("Sends to {} {at} {place}{what}", shown(&self.to)),
            (true, true, false) => format!("Sends something {at} {place}. Meccha cannot read to whom, only what is open there: “{}”{what}", cap(&self.title, 300)),
            (true, true, true) => format!("Sends something {at} {place}. Meccha cannot read to whom{what}"),
            _ => format!("Sends or publishes something {at} {place}{what}"),
        }
    }
}

fn put<'a>(tool: &str, input: &'a Value) -> Option<&'a Value> {
    input.get(if tool == "Browser" { "@page" } else { "@desk" })
}

/// What a placed call sends. Where nothing was looked up it is known by its
/// site or program alone, and with neither the place is empty.
pub fn of_call(tool: &str, input: &Value) -> Vec<Sending> {
    if !super::of_call(tool, input).iter().any(|e| e == POSTS) {
        return Vec::new();
    }
    let all: Vec<Sending> = put(tool, input).and_then(|p| p.get("sends")).and_then(|s| serde_json::from_value(s.clone()).ok()).unwrap_or_default();
    if !all.is_empty() {
        return all;
    }
    let places = if tool == "Browser" { crate::tools::browser::sites(input) } else { crate::tools::computer::programs(input) };
    let mut out: Vec<Sending> = places.into_iter().filter(|p| p != meccha_desk::hands::MOUSE).map(|place| Sending { place, unsure: true, ..Sending::default() }).collect();
    if out.is_empty() {
        out.push(Sending { unsure: true, ..Sending::default() });
    }
    out
}

/// Whether a call does nothing beside writing and sending it.
pub fn alone(tool: &str, input: &Value) -> bool {
    let shared = tool == "Computer" && crate::tools::computer::asks_for_the_mouse(input);
    !shared && put(tool, input).is_some_and(|p| p.get("alone") == Some(&Value::Bool(true)))
}

/// Whether the person already lets Meccha work there, as the engine noted it
/// for the question ([`super::super::PermissionEngine::as_asked`]).
pub fn works(tool: &str, input: &Value) -> bool {
    put(tool, input).is_some_and(|p| p.get("works") == Some(&Value::Bool(true)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(all: &[(&str, &str)]) -> Vec<(String, String)> {
        all.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn who_gets_it_is_read_where_it_can_be() {
        let chat = [("button", "Emoji"), ("text box", "Message #general")];
        for (name, place, title, near, written, to, unsure) in [
            // A mail: its own field.
            ("Send", "Mail", "Lunch - Mail", &[("text box", "Body")][..], fields(&[("To", "anna@x.example"), ("Cc", "bob@x.example"), ("Body", "At one?")]), "anna@x.example, bob@x.example", false),
            // A chat: the field it is written in.
            ("Send", "Chatter", "Chatter", &chat[..], fields(&[("Message #general", "hi")]), "#general", false),
            ("Send", "chat.example", "x", &[("textbox", "Type a message to Anna Smith…")][..], vec![], "Anna Smith", false),
            ("", "Chatter", "Chatter", &[("text box", "Nachricht an Jörg")][..], vec![], "Jörg", false),
            // Else the title, and that is said.
            ("Send", "Chatter", "(2) Anna Smith | Chatter", &[("text box", "Type a message")][..], vec![], "“Anna Smith”", true),
            ("Send", "web.chatter.example", "(12) Chatter", &[("textbox", "Message")][..], vec![], "?", true),
            // Put up for whoever comes by.
            ("Submit", "forms.example", "Step 3 of 10", &[("textbox", "Name")][..], fields(&[("Name", "Ada")]), "", false),
            ("Publish", "blog.example", "My day", &[][..], vec![], "", false),
        ] {
            let s = sending(name, place, title, near, &written);
            assert_eq!((s.whom().as_str(), s.unsure), (to, unsure), "{name} in {title}: {s:?}");
        }
        let s = sending("Send", "Mail", "", &[], &fields(&[("To", "anna@x.example"), ("Search", "x"), ("Subject", "Lunch"), ("Body", "At one?")]));
        assert_eq!(s.what, "Lunch · At one?");
        assert_eq!(s.sentence(), "Sends to anna@x.example in Mail: “Lunch · At one?”");
        // All of it is handed on, with its lines; what is left out is said.
        let long = |n: usize| sending("Send", "Mail", "", &[], &fields(&[("To", "anna@x.example"), ("Body", &format!("Hi\n\n{}\n", "ü".repeat(n - 4)))]));
        let s = long(100_000);
        assert!(s.what.starts_with("Hi\n\nü") && s.what.chars().count() == 100_000 && !s.cut);
        assert!(serde_json::to_value(&s).unwrap().get("cut").is_none() && s.sentence().chars().count() < 300, "{}", s.sentence());
        let s = long(100_001);
        assert!(s.what.chars().count() == 100_000 && serde_json::to_value(&s).unwrap()["cut"] == true);
        assert!(sending("Send", "Mail", "Mail", &[], &[]).sentence().contains("cannot read to whom"));
        assert_eq!(sending("Submit", "forms.example", "Step 1", &[], &[]).sentence(), "Sends or publishes something on forms.example");
    }

    #[test]
    fn a_search_or_a_filter_sends_nothing() {
        let written = fields(&[("Your comment", "Well said")]);
        assert!(sends_nothing("Reply", &[("link", "Home"), ("searchbox", "Search")], &[]), "it opens the box");
        assert!(!sends_nothing("Reply", &[("textbox", "Your answer")], &[]), "a picture may be in it");
        assert!(!sends_nothing("Comment", &[], &written) && !sends_nothing("Post", &[], &[]) && !sends_nothing("Send", &[], &[]));
        assert!(sought("Submit", &[("searchbox", "Books")]));
        assert!(sought("Submit", &[("combobox", "Sort by"), ("textbox", "Filter by name"), ("button", "Menu"), ("textbox", "Name")]));
        assert!(sought("Submit search", &[]) && sought("Submit query", &[("textbox", "Name")]));
        for (name, near) in [
            ("Submit", &[("textbox", "Email")][..]),
            ("Submit", &[("textbox", "Search city"), ("textbox", "Your name")][..]),
            ("Submit", &[("button", "Clear"), ("textbox", "Search")][..]),
            ("Submit", &[][..]),
            ("Send", &[("textbox", "Search")][..]),
        ] {
            assert!(!sought(name, near), "{name} after {near:?}");
        }
    }
}
