//! Whose words were heard, and whether they cut in.
//!
//! The microphone hears Meccha's own voice from the loudspeaker. What was
//! heard is held against what Meccha has just said, and only the rest is the
//! person's. "Mhm" while Meccha speaks is no interruption. This is the last
//! sieve, behind an echo canceller where there is one.

use super::{is_one_of, units};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heard {
    /// Nothing of the person's: silence, noise, Meccha's own voice.
    Nothing,
    /// They listen: "mhm", "okay".
    Along,
    /// Stop: the voice, and what it is at.
    Stop,
    /// Be quiet, and go on.
    Quiet,
    /// The person's words.
    Words(String),
}

/// Said by a listener who does not want the word.
const ALONG: &str = "mhm|mm|mmm|hm|hmm|uh huh|uhuh|yeah|yes|yep|okay|ok|right|sure|I see|aha|ah|oh|wow|cool|nice|\
    ja|jaja|genau|gut|stimmt|achso|ach so|alles klar|oui|ouais|d'accord|bien|sì|si|certo|va bene|sí|vale|claro|bueno|\
    sim|certo|tá|está bem|goed|precies|tak|dobrze|no tak|jasne|ναι|εντάξει|vâng|ừ|được|نعم|حسنا|تمام|네|응|그래|はい|うん|ええ|なるほど|嗯|好|好的|对|是";

const STOP: &str = "stop|stop it|stop that|stop now|stop please|please stop|cancel|cancel that|halt|\
    stopp|anhalten|hör auf|hör auf damit|abbrechen|brich ab|arrête|arrête ça|arrêtez|annule|fermati|basta|ferma|annulla|\
    para|detente|cancela|alto|pare|pára|cancele|hou op|stoppen|annuleer|przestań|zatrzymaj się|anuluj|σταμάτα|ακύρωσε|\
    dừng lại|dừng|thôi|hủy|توقف|قف|الغ|멈춰|그만|취소|止めて|やめて|ストップ|キャンセル|停|停下|停止|取消";

const QUIET: &str = "quiet|be quiet|quiet please|silence|hush|shut up|stop talking|don't talk|\
    ruhe|sei still|sei ruhig|leise|still|sprich nicht|tais-toi|silence|chut|zitto|silenzio|taci|cállate|silencio|calla|\
    cala-te|quieto|fica quieto|silêncio|stil|wees stil|cicho|bądź cicho|σιωπή|ησυχία|im lặng|im đi|اسكت|هدوء|조용히|조용히 해|静かに|静かにして|黙って|安静|别说话|闭嘴";

/// Which of `heard` are also in `own`, in the same order: the longest such
/// row.
fn shared(heard: &[(usize, String)], own: &[(usize, String)]) -> Vec<bool> {
    let (n, m) = (heard.len(), own.len());
    let mut best = vec![vec![0u16; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            best[i][j] = if heard[i].1 == own[j].1 { best[i + 1][j + 1] + 1 } else { best[i + 1][j].max(best[i][j + 1]) };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, vec![false; n]);
    while i < n && j < m {
        if heard[i].1 == own[j].1 {
            out[i] = true;
            (i, j) = (i + 1, j + 1);
        } else if best[i + 1][j] >= best[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// What of `text` is not Meccha's own voice; `own` is what it said while
/// this was heard, and shortly before.
fn theirs<'a>(text: &'a str, own: &str) -> &'a str {
    let heard = units(text);
    let own = units(own);
    if own.is_empty() || heard.is_empty() {
        return text;
    }
    let shared = shared(&heard, &own);
    let same = shared.iter().filter(|s| **s).count();
    // Small words are in every sentence: a few of them prove nothing.
    if same * 2 < heard.len() {
        return text;
    }
    // Echo first, then the person: they cut in at the end. One word that
    // does not fit is a word misheard.
    let after = shared.iter().rposition(|s| *s).map_or(0, |at| at + 1);
    if heard.len() - after >= 2 {
        &text[heard[after].0..]
    } else {
        ""
    }
}

/// What was heard. `own`: what Meccha said meanwhile, empty when it was
/// silent and has been for a moment. `speaking`: it speaks still.
pub fn heard(text: &str, own: &str, speaking: bool) -> Heard {
    // An order to stop counts also where Meccha says the word itself: once
    // too often silent is better than once not.
    if is_one_of(text, STOP) {
        return Heard::Stop;
    }
    if is_one_of(text, QUIET) {
        return Heard::Quiet;
    }
    let theirs = theirs(text, own).trim();
    if units(theirs).is_empty() {
        return Heard::Nothing;
    }
    if is_one_of(theirs, STOP) {
        return Heard::Stop;
    }
    if is_one_of(theirs, QUIET) {
        return Heard::Quiet;
    }
    if speaking && is_one_of(theirs, ALONG) {
        return Heard::Along;
    }
    Heard::Words(theirs.to_string())
}

const NO: &str = "no|nope|no thanks|no thank you|don't|don't do it|don't do that|better not|leave it|not now|\
    nein|nee|nö|nein danke|lass es|lass das|lieber nicht|nicht machen|non|non merci|laisse|no grazie|lascia stare|no gracias|déjalo|\
    não|não obrigado|deixa|nie|nie rób tego|zostaw|όχι|μην το κάνεις|không|không được|لا|لا تفعل|아니|아니요|하지 마|いいえ|いや|やめておいて|不|不要|不行|别";

/// A plain no, which needs no loudspeaker told apart: at worst something is
/// not done.
pub fn no(text: &str) -> bool {
    is_one_of(text, NO) || is_one_of(text, STOP)
}

/// Whether it only agrees: "yes", "okay".
pub fn agrees(text: &str) -> bool {
    is_one_of(text, ALONG) || yes(text)
}

const YES: &str = "yes|yes please|yes do it|yes go ahead|go ahead|do it|allow it|yes allow it|\
    ja|ja bitte|ja mach das|mach das|mach es|erlaube es|oui|oui vas-y|vas-y|sì|sì fallo|fallo|sí|sí hazlo|hazlo|sim|sim faz isso|faz isso|\
    ja doe maar|doe maar|ja graag|tak|tak zrób to|zrób to|ναι|ναι κάν' το|vâng|có|làm đi|نعم|نعم افعل|네|네 해주세요|はい|はいお願いします|お願いします|是|是的|可以";

/// A plain yes that nobody says only to show that they listen: "okay",
/// "right" and "mhm" are none.
pub fn yes(text: &str) -> bool {
    is_one_of(text, YES)
}

/// Whether these words are the order `order` ("delete it"), said as an
/// answer to it: "yes, delete them", "delete it please".
pub fn is_order(text: &str, order: &str) -> bool {
    let words = |text: &str| units(text).into_iter().map(|(_, unit)| unit).collect::<Vec<_>>();
    let mut said = words(text);
    if said.first().is_some_and(|first| first == "yes") {
        said.remove(0);
    }
    if said.last().is_some_and(|last| last == "please") {
        said.pop();
    }
    let any = |word: &str| matches!(word, "it" | "them" | "that" | "this");
    let order = words(order);
    said.len() == order.len() && said.iter().zip(&order).all(|(said, meant)| said == meant || any(said) && any(meant))
}

/// Whether what is heard so far, while Meccha speaks, is reason enough to
/// fall silent: an order, or two words that are not its own.
pub fn cuts_in(text: &str, own: &str) -> bool {
    match heard(text, own, true) {
        Heard::Stop | Heard::Quiet => true,
        Heard::Words(words) => units(&words).len() >= 2,
        Heard::Nothing | Heard::Along => false,
    }
}

/// The one of `labels` that was said.
pub fn choice(text: &str, labels: &[String]) -> Option<usize> {
    let spoken = |text: &str| units(text).into_iter().map(|(_, unit)| unit).collect::<Vec<_>>();
    let text = spoken(text);
    labels.iter().position(|label| !text.is_empty() && spoken(label) == text)
}

/// The beginning of `text` that was heard when `share` (0 to 1) of it had
/// sounded: whole words only.
pub fn up_to(text: &str, share: f32) -> &str {
    let letters = (text.chars().count() as f32 * share.clamp(0.0, 1.0)) as usize;
    let end = text.char_indices().nth(letters).map_or(text.len(), |(at, _)| at);
    if end == text.len() {
        return text;
    }
    let last = units(text).into_iter().map(|(at, _)| at).take_while(|at| *at <= end).last().unwrap_or(0);
    text[..last].trim_end()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_yes_is_more_than_a_sound_of_agreement_and_an_order_is_said_whole() {
        for text in ["Yes.", "yes, please", "Go ahead!", "Ja.", "はい。"] {
            assert!(yes(text), "{text}");
        }
        for text in ["okay", "mhm", "right", "yeah", "yes but wait", "yesterday", "no", "", "I said yes to him"] {
            assert!(!yes(text), "{text}");
        }
        for text in ["Delete it.", "delete them", "Yes, delete that, please."] {
            assert!(is_order(text, "delete it"), "{text}");
        }
        for text in ["yes", "delete", "do not delete it", "don't delete it", "delete it not", "send it", "delete everything", ""] {
            assert!(!is_order(text, "delete it"), "{text}");
        }
    }

    const OWN: &str = "The tests are green again, and I have saved your changes.";

    fn words(text: &str) -> Heard {
        Heard::Words(text.into())
    }

    #[test]
    fn its_own_voice_is_not_the_persons() {
        for echo in ["The tests are green again", "the test are green again and I", "saved your changes.", "Tests are cream again and I have saved your changes"] {
            assert_eq!(heard(echo, OWN, true), Heard::Nothing, "{echo}");
        }
        assert_eq!(heard("我找到了两个地方", "我找到了两个地址写错的地方，都很容易改好。", true), Heard::Nothing);
    }

    #[test]
    fn the_person_is_heard_over_it_and_after_it() {
        assert_eq!(heard("wait, which file did you change", OWN, true), words("wait, which file did you change"));
        assert_eq!(heard("The tests are green again, show me the diff", OWN, true), words("show me the diff"));
        // Small words in common are no echo.
        assert_eq!(heard("and I want the other one", OWN, true), words("and I want the other one"));
        assert_eq!(heard("open the window", "", false), words("open the window"));
    }

    #[test]
    fn a_listeners_mhm_cuts_nothing_off_and_is_an_answer_when_it_is_silent() {
        for along in ["Mhm.", "Okay", "Ja, genau"] {
            let expected = if along == "Ja, genau" { words(along) } else { Heard::Along };
            assert_eq!(heard(along, OWN, true), expected, "{along}");
        }
        assert_eq!(heard("Okay", "", false), words("Okay"));
    }

    #[test]
    fn it_falls_silent_for_words_and_not_for_a_sound() {
        for (text, cuts) in [("the tests are", false), ("mhm", false), ("no wait", true), ("stop", true), ("uh", false)] {
            assert_eq!(cuts_in(text, OWN), cuts, "{text}");
        }
    }

    #[test]
    fn a_no_and_one_of_the_choices() {
        assert!(no("No.") && no("Nein, danke") && no("stop") && !no("no idea, look it up"));
        let labels = ["Blue".to_string(), "Dark green".into()];
        assert_eq!((choice("dark green.", &labels), choice("green", &labels), choice("", &labels)), (Some(1), None, None));
    }

    #[test]
    fn how_far_it_was_heard_ends_at_a_word() {
        assert_eq!(up_to("The tests are green again.", 0.5), "The tests");
        assert_eq!(up_to("The tests are green again.", 0.0), "");
        assert_eq!(up_to("The tests are green again.", 1.0), "The tests are green again.");
    }

    #[test]
    fn stop_always_counts() {
        for stop in ["Stop!", "stop it", "Hör auf.", "止めて", "توقف"] {
            assert_eq!(heard(stop, OWN, true), Heard::Stop, "{stop}");
            assert_eq!(heard(stop, "Say stop it to stop.", true), Heard::Stop, "{stop}");
        }
        assert_eq!(heard("The tests are green again, stop it", OWN, true), Heard::Stop);
        assert_eq!(heard("Be quiet.", OWN, true), Heard::Quiet);
        // A sentence with the word in it is a sentence.
        assert_eq!(heard("stop the server and start it again", OWN, true), words("stop the server and start it again"));
    }
}
