//! When the person has finished. A pause alone does not say it: people stop
//! to think in the middle of a sentence. So the words count as well: after
//! "and" or a comma more is to come, after a whole sentence hardly.

use std::time::Duration;

/// After a sentence that is whole. With 600 ms, 5 of 8 who stopped for 0.7 s
/// were cut off (`who_stops_to_think_is_not_cut_off`).
const WHOLE: Duration = Duration::from_millis(800);
/// Where the words do not tell.
const UNSURE: Duration = Duration::from_millis(1000);
/// In the middle of a sentence.
const OPEN: Duration = Duration::from_millis(2200);

/// Words nobody ends with, in the languages of the speech model. Only those
/// that end a sentence in none of the others: "turn it on", "mach das auf"
/// and "no" are finished.
const OPENING: &str = "and or but because if when which the a an to of for with at from my your than um uh er \
    und oder aber weil dass wenn ob der die dem ein eine einen für im am mein dein äh ähm \
    et ou parce que qui le les un une des de du au avec pour dans mon euh \
    ma perché che il lo gli uno di del della con nel mio ehm \
    y pero porque el los unos unas por en eh \
    os uma meu minha \
    en of maar omdat dat als het een van voor met naar mijn \
    i lub ale że jeśli gdy z w dla mój \
    και ή αλλά γιατί ότι αν το τα τον την ένα μια με για από στο στη εε \
    và hoặc nhưng vì nếu khi rằng của cho với trong một \
    و أو لكن لأن أن إذا في من إلى على مع \
    그리고 하지만 그런데 그래서 만약 음 \
    そして でも だから えっと あの 和 但是 因为 如果 然后 嗯";

/// How long a silence after these words means that they are finished.
pub fn pause(text: &str) -> Duration {
    let text = text.trim_end();
    let last = text.split_whitespace().next_back().unwrap_or("");
    let word: String = last.chars().filter(|c| c.is_alphanumeric() || *c == '\'').flat_map(char::to_lowercase).collect();
    let ends = text.trim_end_matches(['"', '”', '»', ')', '」']);
    if text.is_empty() {
        return UNSURE;
    }
    // The model writes a full stop also where somebody only stopped, so the
    // last word goes first.
    if ends.ends_with([',', ':', ';', '-', '–', '…', '、', '，']) || ends.ends_with("...") || OPENING.split_whitespace().any(|open| open == word) {
        return OPEN;
    }
    if ends.ends_with(['.', '?', '!', '。', '？', '！', '؟']) {
        WHOLE
    } else {
        UNSURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pause_in_the_middle_of_a_sentence_is_not_the_end() {
        for text in ["Open the file and", "Open the file and.", "Wenn das fertig ist,", "I want to, um...", "Je voudrais que", "もし、"] {
            assert_eq!(pause(text), OPEN, "{text}");
        }
        for text in ["Open the file.", "Ist das fertig?", "テストを実行してください。", "He said \"yes.\""] {
            assert_eq!(pause(text), WHOLE, "{text}");
        }
        for text in ["", "open the file", "yes", "turn it on", "mach das auf", "no"] {
            assert_eq!(pause(text), UNSURE, "{text}");
        }
    }
}
