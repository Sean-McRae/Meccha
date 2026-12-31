//! Who gets what is sent, compared as a set: whoever was not among those the
//! person allowed is a new question, however alike the names are. The
//! browser and the desktop judge by this alike.

use super::Sending;
use std::collections::BTreeSet;

/// The recipients a text names, as they are written: apart at commas,
/// semicolons and line ends, but not within quotes or brackets.
pub fn each(text: &str) -> Vec<String> {
    let mut all = vec![String::new()];
    let mut until: Option<char> = None;
    for c in text.chars() {
        if until.is_some() {
            until = until.filter(|end| *end != c);
        } else if matches!(c, ',' | ';' | '\n' | '\r' | '，' | '；' | '、') {
            all.push(String::new());
            continue;
        } else {
            until = [('"', '"'), ('“', '”'), ('<', '>'), ('(', ')')].iter().find(|(from, _)| *from == c).map(|(_, to)| *to);
        }
        all.last_mut().unwrap().push(c);
    }
    all.iter().map(|one| one.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|one| !one.is_empty()).collect()
}

/// By which one is known: every address it shows, else the whole name.
pub(super) fn known(one: &str) -> String {
    let low = one.to_lowercase();
    let mut at: Vec<&str> = low.split('<').skip(1).filter_map(|rest| rest.split('>').next()).map(|a| a.trim().trim_start_matches("mailto:")).filter(|a| !a.is_empty()).collect();
    at.sort_unstable();
    at.dedup();
    if at.is_empty() { low.replace('"', " ").split_whitespace().collect::<Vec<_>>().join(" ") } else { at.join(" ") }
}

/// Whether all that `now` names were in `had`. Nobody is not the same as
/// somebody, either way.
pub fn covers(had: &str, now: &str) -> bool {
    // A web hook is one place, to the letter.
    if had.starts_with('/') || now.starts_with('/') {
        return had == now;
    }
    let set = |text: &str| each(text).iter().map(|one| known(one)).collect::<BTreeSet<_>>();
    let (had, now) = (set(had), set(now));
    had.is_empty() == now.is_empty() && now.is_subset(&had)
}

/// For whoever reads it: of very many the first, and how many more.
pub fn shown(to: &str) -> String {
    const MOST: usize = 1000;
    if to.chars().count() <= MOST {
        return to.to_string();
    }
    let all = each(to);
    let mut long = 0;
    let fit = all.iter().take_while(|one| { long += one.chars().count() + 2; long <= MOST }).count();
    if fit == 0 { crate::pilot::page::cap(to, MOST) } else { format!("{} and {} more", all[..fit].join(", "), all.len() - fit) }
}

impl Sending {
    /// Whether this goes to the same place as `had`, and to nobody who did
    /// not get that. `first`: the call does nothing before this press, so the
    /// title is still the one that was asked about, and says it where nothing
    /// else does.
    pub fn within(&self, had: &Sending, first: bool) -> bool {
        let title = |s: &Sending| s.title.to_lowercase();
        (had.place.is_empty() || had.place == self.place) && covers(&had.to, &self.to) && (!self.to.is_empty() || !first || title(self) == title(had))
    }
}

#[cfg(test)]
mod tests {
    use super::super::sending;
    use super::*;

    #[test]
    fn one_more_or_somebody_else_is_never_covered() {
        for (had, now, same) in [
            ("Anna", "anna", true),
            ("Anna, Bob", "Bob; Anna", true),
            ("Anna, Bob", "Bob", true),
            ("Anna", "Anna, Eve", false),
            ("Anna, Eve", "Eve, Anna, Bob", false),
            ("Anna", "Annabel", false),
            ("Annabel", "Anna", false),
            ("Anna Smith", "Anna", false),
            ("\"Smith, Anna\"", "Anna", false),
            ("\"Smith, Anna\" <anna@x.example>", "Anna@x.example", true),
            ("Anna <anna@x.example>", "Anna <anna@y.example>", false),
            ("Anna <anna@x.example>", "Anna", false),
            ("Anna", "Anna <anna@x.example>", false),
            ("Anna <anna@x.example>", "Anna <anna@x.example> <eve@x.example>", false),
            ("anna@x.example", "anna@x.example.org", false),
            ("#team", "#team-leads", false),
            ("#team", "team", false),
            ("#team", "#Team", true),
            ("Anna", "", false),
            ("", "Anna", false),
            ("", "", true),
            ("?", "“Anna”", false),
            ("“Anna, Bob”", "“Anna”", false),
        ] {
            assert_eq!(covers(had, now), same, "{had:?} then {now:?}");
        }
    }

    #[test]
    fn cc_and_the_title_count_and_nobody_is_cut_away() {
        let fields = |all: &[(&str, &str)]| all.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        let mail = |all: &[(&str, &str)]| sending("Send", "Mail", "", &[], &fields(all));
        let anna = mail(&[("To", "Anna")]);
        assert!(mail(&[("Cc", "Anna")]).within(&anna, true));
        for more in ["Cc", "Bcc", "Cci", "Blindkopie", "Recipient email"] {
            assert!(!mail(&[("To", "Anna"), (more, "Eve")]).within(&anna, false), "{more}");
        }
        let many: String = (0..300).map(|i| format!("person{i}@x.example, ")).collect();
        let (had, now) = (mail(&[("To", &many)]), mail(&[("To", &format!("{many}eve@x.example"))]));
        assert!(!now.within(&had, true) && now.sentence().contains(" more in Mail"), "{}", now.sentence());
        // The chat that is open, by its title.
        let chat = |title: &str| sending("Send", "Chatter", title, &[("textbox", "Write")], &[]);
        assert!(chat("(3) Team 1 | Chatter").within(&chat("Team 1 | Chatter"), true));
        for other in ["Team 2 | Chatter", "Team 1 leads | Chatter", "#Team 1 | Chatter"] {
            assert!(!chat(other).within(&chat("Team 1 | Chatter"), true), "{other}");
        }
        let there = |place: &str| sending("Send", place, "", &[], &fields(&[("To", "Anna")]));
        assert!(!there("b.example").within(&there("a.example"), false));
    }
}
