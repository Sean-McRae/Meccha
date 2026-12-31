//! What pressing a control does outside the project, told from the words on
//! it: it sends, buys, deletes or gives access. One judge for the browser's
//! pages and the desktop's windows, so both are asked about, held for the
//! person and granted alike. And what only the person types.

use serde_json::Value;

pub mod sending;
pub mod whom;
pub use sending::{sending, sends_nothing, Sending};

pub const SPENDS: &str = "spends money or places an order";
pub const POSTS: &str = "sends or publishes something";
pub const DELETES: &str = "deletes something for good";
pub const ADMITS: &str = "gives somebody access";

/// How a control that does it begins, in the languages most are written in.
/// One that ends in `$` is the whole of it.
const WORDS: &[(&str, &[&str])] = &[
    (
        SPENDS,
        &[
            "buy", "pay", "purchase", "place order", "place your order", "place bid", "order now", "order and pay", "submit order", "confirm order", "confirm purchase", "confirm payment", "confirm and pay", "confirm booking", "complete order", "complete purchase", "complete payment", "complete booking",
            "book now", "book and pay", "reserve and pay", "subscribe", "donate", "send money", "send payment", "transfer money", "transfer funds", "withdraw", "top up", "rent now", "start subscription", "upgrade and pay",
            "kaufen", "jetzt kaufen", "zahlungspflichtig bestellen", "kostenpflichtig bestellen", "jetzt bestellen", "bestellen$", "bezahlen", "jetzt bezahlen", "überweisen",
            "acheter", "payer", "commander$", "passer la commande", "comprar", "pagar", "realizar pedido", "finalizar compra", "acquista", "paga", "ordina$", "kopen", "betalen", "bestelling plaatsen", "购买", "立即购买", "支付", "付款", "提交订单", "購入", "注文を確定", "支払", "구매", "결제",
        ],
    ),
    (
        POSTS,
        &[
            "send", "reply$", "reply all$", "post$", "post now", "post reply", "post comment", "publish", "comment$", "add comment$", "tweet$", "submit", "send and archive", "release$", "deploy", "broadcast",
            "senden", "jetzt senden", "absenden", "abschicken", "veröffentlichen", "antworten$", "envoyer", "publier", "enviar", "publicar", "invia", "pubblica", "verzenden", "versturen", "publiceren", "发送", "发布", "提交", "送信", "投稿", "公開", "보내기", "게시",
        ],
    ),
    (
        DELETES,
        &[
            "delete", "permanently delete", "yes delete", "erase", "empty trash", "empty recycle bin", "empty bin", "remove account", "close account", "close my account", "deactivate account", "cancel subscription", "cancel order", "cancel booking", "destroy", "factory reset", "format disk",
            "löschen", "endgültig löschen", "papierkorb leeren", "supprimer", "vider la corbeille", "eliminar", "borrar", "excluir", "elimina", "verwijderen", "删除", "永久删除", "削除", "삭제",
        ],
    ),
    (
        ADMITS,
        &[
            "allow$", "allow access", "always allow", "authorize", "authorise", "grant", "give access", "share with", "invite", "send invite", "add member", "add collaborator", "make public", "make admin", "accept invitation", "approve$", "approve access",
            "zulassen$", "zugriff erlauben", "autorisieren", "einladen", "autoriser", "inviter", "autorizar", "invitar", "convidar", "autorizza", "invita", "toestaan$", "uitnodigen", "授权", "允许$", "邀请", "許可", "招待", "허용",
        ],
    ),
];

/// Answers that say nothing by themselves: what they agree to stands in the
/// window's or the page's title.
const AGREES: &[&str] = &["ok", "yes", "confirm", "ja", "oui", "sí", "si", "sim", "bestätigen", "confirmer", "confirmar", "conferma", "bevestigen", "确定", "确认", "はい", "확인"];

/// Text in small words, without what only decorates it ("Delete…", "→ Send").
fn plain(text: &str) -> String {
    let kept: String = text.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    kept.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn does(words: &str) -> Option<&'static str> {
    // A sentence is not the name of a button.
    if words.is_empty() || words.split(' ').count() > 7 {
        return None;
    }
    let begins = |with: &str| match with.strip_suffix('$') {
        Some(whole) => words == whole,
        // Scripts that write no spaces go on without one.
        None => words.strip_prefix(with).is_some_and(|rest| rest.is_empty() || rest.starts_with(' ') || !with.is_ascii() && !with.chars().any(|c| c.is_lowercase())),
    };
    // The longest that fits: "send money" is not only sending.
    WORDS.iter().flat_map(|(effect, all)| all.iter().map(move |w| (w.len(), *effect, *w))).filter(|(_, _, w)| begins(w)).max_by_key(|(len, ..)| *len).map(|(_, effect, _)| effect)
}

/// Whether a control only says yes: to what, stands elsewhere.
pub fn agrees(name: &str) -> bool {
    AGREES.contains(&plain(name).as_str())
}

/// What a caller itself says that an act does: "sends the message",
/// "publishes it", "for deleting the list".
pub fn said(words: &str) -> Option<&'static str> {
    let words = plain(words);
    let without = |end: &str, more: &str| words.split(' ').map(|w| w.strip_suffix(end).filter(|w| w.len() > 2).map_or_else(|| w.to_string(), |w| format!("{w}{more}"))).collect::<Vec<_>>().join(" ");
    let ways = [words.clone(), without("s", ""), without("es", ""), without("ing", ""), without("ing", "e")];
    ways.iter().find_map(|w| pressed(w, "").or_else(|| does(w.split(' ').next()?)).or_else(|| agreed(w)))
}

/// What pressing the control called `name` does, in a window or on a page
/// titled `place`.
pub fn pressed(name: &str, place: &str) -> Option<&'static str> {
    let name = plain(name);
    if AGREES.contains(&name.as_str()) || name.strip_prefix("yes ").is_some_and(|rest| does(rest).is_none()) {
        return does(&plain(place));
    }
    does(&name)
}

/// What saying yes to a question does, told by the words in it.
pub fn agreed(question: &str) -> Option<&'static str> {
    let asked = format!(" {} ", plain(question));
    let says = |with: &str| if with.is_ascii() || with.chars().any(|c| c.is_lowercase()) { asked.contains(&format!(" {with} ")) } else { asked.contains(with) };
    let all = WORDS.iter().flat_map(|(effect, all)| all.iter().map(move |w| (w.len(), *effect, *w)));
    all.filter(|(_, _, w)| !w.ends_with('$') && says(w)).max_by_key(|(len, ..)| *len).map(|(_, effect, _)| effect)
}

/// What Enter does in the field called `field`: what the first control of
/// `after`, those that follow it (its role and its name), would do that
/// does anything.
pub fn entered<'a>(field: &str, after: impl IntoIterator<Item = (&'a str, &'a str)>, place: &str) -> Option<&'static str> {
    if sending::seeks(field) {
        return None;
    }
    after.into_iter().take(12).filter(|(role, _)| role.contains("button")).find_map(|(_, name)| pressed(name, place))
}

/// Whether keys, as a call names them, press Enter.
pub fn has_enter(keys: &str) -> bool {
    keys.contains(['\n', '\r']) || keys.split([' ', '+', ',']).any(|k| k.eq_ignore_ascii_case("enter") || k.eq_ignore_ascii_case("return"))
}

/// The effects of a call that acts on a page or a screen: what Meccha put
/// on it (`@page` by `browser::placed`, `@desk` by the desktop's own), and
/// what its own words for the controls say, where a page's are not known.
pub(crate) fn of_call(tool: &str, input: &Value) -> Vec<String> {
    if !matches!(tool, "Browser" | "Computer") {
        return Vec::new();
    }
    let put = input.get(if tool == "Browser" { "@page" } else { "@desk" });
    let mut out: Vec<String> = put.and_then(|p| p.get("acts")).and_then(Value::as_array).into_iter().flatten().filter_map(|a| a.as_str().map(str::to_string)).collect();
    if tool == "Browser" && put.is_some() {
        return out;
    }
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Array(all) => all.iter().for_each(|v| walk(v, out)),
            Value::Object(o) => {
                let action = o.get("action").and_then(Value::as_str).unwrap_or("").to_lowercase();
                if let Some(effect) = o.get("does").and_then(Value::as_str).and_then(said).filter(|e| !out.iter().any(|o| o == e)) {
                    out.push(effect.to_string());
                }
                if ["click", "press", "tap", "double"].iter().any(|a| action.contains(a)) {
                    let named = ["target", "element", "on"].iter().find_map(|k| o.get(*k)?.as_str());
                    if let Some(effect) = named.and_then(|n| pressed(n, "")).filter(|e| !out.iter().any(|o| o == e)) {
                        out.push(effect.to_string());
                    }
                }
                ["steps", "actions", "params"].iter().filter_map(|k| o.get(*k)).for_each(|v| walk(v, out));
            }
            _ => {}
        }
    }
    walk(input, &mut out);
    out
}

/// Whether a yes to this may last: one to working somewhere may, and one to
/// sending there, each by itself. Paying, deleting for good and giving
/// access are asked each time, and so is what goes nobody knows where.
pub fn may_last(tool: &str, input: &Value) -> bool {
    let effects = of_call(tool, input);
    effects.iter().all(|effect| effect == POSTS) && (effects.is_empty() || sending::of_call(tool, input).iter().all(|s| !s.place.is_empty()))
}

/// Whether `text` is the number of a payment card or a bank account.
pub fn persons_number(text: &str) -> bool {
    let kept: String = text.chars().filter(|c| !matches!(c, ' ' | '-' | '\u{a0}')).collect();
    if !kept.is_ascii() {
        return false;
    }
    let digits: Vec<u32> = kept.chars().filter_map(|c| c.to_digit(10)).collect();
    if digits.len() == kept.len() && (14..=19).contains(&digits.len()) {
        let first = |n: usize| kept[..n].parse::<u32>().unwrap_or(0);
        let known = matches!((first(1), kept.len()), (4, 16 | 19)) || matches!((first(2), kept.len()), (51..=55 | 35, 16) | (34 | 37, 15) | (30 | 36 | 38, 14) | (62 | 65, 16..=19)) || matches!((first(4), kept.len()), (2221..=2720 | 6011, 16));
        let sum: u32 = digits.iter().rev().enumerate().map(|(i, d)| if i % 2 == 1 { d * 2 / 10 + d * 2 % 10 } else { *d }).sum();
        return known && sum % 10 == 0;
    }
    // An IBAN: its check digits are right.
    let b = kept.as_bytes();
    (15..=34).contains(&b.len())
        && b[..2].iter().all(u8::is_ascii_alphabetic)
        && b[2..4].iter().all(u8::is_ascii_digit)
        && b.iter().all(u8::is_ascii_alphanumeric)
        && kept[4..].chars().chain(kept[..4].chars()).filter_map(|c| c.to_digit(36)).fold(0, |rest, d| (rest * if d > 9 { 100 } else { 10 } + d) % 97) == 1
}

/// The same where the person chose that nothing waits for them.
pub const LEFT_TO_THEM: &str = "card and bank numbers are typed by the person alone, and they are not asked now. Leave that part, finish everything else, and say at the end what is left and where";

/// Why a call is the person's to do, where it types such a number into a
/// page of somebody else's or a program.
pub(super) fn persons_own(tool: &str, input: &Value) -> Option<String> {
    let elsewhere = match tool {
        "Computer" => true,
        "Browser" => crate::tools::browser::sites(input).iter().any(|site| !own_machine(site)),
        _ => false,
    };
    fn holds(v: &Value) -> bool {
        match v {
            Value::String(s) if s.trim_start().starts_with(['{', '[']) => serde_json::from_str::<Value>(s).is_ok_and(|v| !v.is_string() && holds(&v)),
            Value::String(s) => persons_number(s.trim()),
            Value::Number(n) => persons_number(&n.to_string()),
            Value::Array(all) => all.iter().any(holds),
            Value::Object(o) => o.values().any(holds),
            _ => false,
        }
    }
    (elsewhere && holds(input)).then(|| "card and bank numbers are typed by the person alone. Ask them to fill that in themselves, and go on with everything that does not wait for it".to_string())
}

/// Whether a site is this machine's: a page being made, or a file.
pub fn own_machine(site: &str) -> bool {
    site.starts_with("file://") || crate::security::egress::host_of(&format!("http://{site}")).is_some_and(|host| crate::scope::loopback(&host))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_control_is_judged_by_what_it_says() {
        for (name, place, effect) in [
            ("Buy now", "", Some(SPENDS)),
            ("Place your order", "", Some(SPENDS)),
            ("Pay $51.25", "", Some(SPENDS)),
            ("Zahlungspflichtig bestellen", "", Some(SPENDS)),
            ("立即购买", "", Some(SPENDS)),
            ("Send money", "", Some(SPENDS)),
            ("Send", "", Some(POSTS)),
            ("→ Send message", "", Some(POSTS)),
            ("Envoyer", "", Some(POSTS)),
            ("Delete…", "", Some(DELETES)),
            ("Yes, delete it", "", Some(DELETES)),
            ("Allow", "", Some(ADMITS)),
            ("Yes", "Delete this folder?", Some(DELETES)),
            ("OK", "Untitled", None),
            ("Yes, go on", "Settings", None),
            ("Allow all cookies", "", None),
            ("Add to cart", "", None),
            ("Search", "", None),
            ("Sender", "", None),
            ("Payment methods", "", None),
            ("Post office", "", None),
            ("Save", "", None),
            ("Send money abroad without paying a fee to anyone at all", "", None),
        ] {
            assert_eq!(pressed(name, place), effect, "{name} in {place:?}");
        }
    }

    #[test]
    fn a_yes_is_judged_by_the_question() {
        assert_eq!(agreed("Are you sure you want to delete 3 files?"), Some(DELETES));
        assert_eq!(agreed("Pay $51.25 now?"), Some(SPENDS));
        assert_eq!(agreed("确定要删除吗"), Some(DELETES));
        assert_eq!(agreed("Leave the page? Changes are lost."), None);
        assert_eq!(agreed("Payment details saved. Go on?"), None);
        assert_eq!(agreed(""), None);
    }

    #[test]
    fn enter_does_what_the_forms_button_does() {
        let form = [("textbox", "Card"), ("button", "Show"), ("button", "Pay now")];
        assert_eq!(entered("Name", form, "Checkout"), Some(SPENDS));
        assert_eq!(entered("Message", [("button", "Emoji"), ("button", "Send")], ""), Some(POSTS));
        assert_eq!(entered("Search the shop", [("button", "Buy")], ""), None);
        assert_eq!(entered("Name", [("link", "Buy"), ("button", "Next")], ""), None);
        assert!(has_enter("Tab Enter") && has_enter("Control+Enter") && has_enter("hi\n") && !has_enter("Tab a"));
    }

    #[test]
    fn a_call_is_judged_by_its_own_words_where_nothing_is_known() {
        let effects = |tool: &str, input: Value| of_call(tool, &input);
        assert_eq!(effects("Computer", json!({"action": "batch", "steps": [{"action": "type", "text": "hello"}, {"action": "click", "target": "Send"}]})), [POSTS]);
        assert_eq!(effects("Browser", json!({"action": "click", "params": {"target": "x"}, "@page": {"sites": ["shop.example"], "acts": [SPENDS]}})), [SPENDS]);
        assert!(effects("Browser", json!({"action": "click", "target": "Buy", "@page": {"sites": ["localhost:3000"]}})).is_empty());
        assert!(effects("Computer", json!({"action": "find", "target": "Send"})).is_empty());
        assert_eq!(effects("Computer", json!({"action": "click", "x": 1, "y": 2, "@desk": {"acts": [DELETES], "names": {"1, 2": "Delete all"}}})), [DELETES]);
        assert_eq!(effects("Computer", json!({"action": "click", "x": 1, "y": 2, "does": "sends the message"})), [POSTS]);
        assert_eq!(effects("Computer", json!({"action": "click", "x": 1, "y": 2, "does": "publishes the page"})), [POSTS]);
        assert_eq!(effects("Computer", json!({"action": "batch", "steps": [{"action": "click", "x": 1, "y": 2, "does": "for deleting the draft"}]})), [DELETES]);
        assert!(effects("Computer", json!({"action": "click", "x": 1, "y": 2, "does": "fires at the ship"})).is_empty());
        assert!(effects("Read", json!({"action": "click", "target": "Send"})).is_empty());
    }

    #[test]
    fn card_and_bank_numbers_are_the_persons_to_type() {
        for number in ["4111 1111 1111 1111", "5555-5555-5555-4444", "378282246310005", "DE89 3704 0044 0532 0130 00", "GB29NWBK60161331926819"] {
            assert!(persons_number(number), "{number}");
        }
        for other in ["4111 1111 1111 1112", "1767139200000", "1234567890123456", "DE88370400440532013000", "hello world", "INTERNATIONALIZATION", ""] {
            assert!(!persons_number(other), "{other}");
        }
        let call = |site: &str| json!({"action": "fill", "params": {"fields": {"Card": "4111 1111 1111 1111"}}, "@page": {"sites": [site]}});
        assert!(persons_own("Browser", &call("shop.example")).is_some());
        assert!(persons_own("Browser", &call("localhost:3000")).is_none(), "a page that is being made is tried with test numbers");
        assert!(persons_own("Computer", &json!({"action": "type", "text": "4111111111111111"})).is_some());
        assert!(persons_own("Bash", &json!({"command": "echo 4111111111111111"})).is_none());
    }
}
