//! The languages of the speech model: telling them apart, and the few words
//! of Meccha's own in each.

pub const LANGUAGES: [&str; 14] = ["ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh"];

pub fn known(code: &str) -> Option<&'static str> {
    let code = code.split(['-', '_']).next().unwrap_or("").to_lowercase();
    LANGUAGES.into_iter().find(|l| *l == code)
}

/// Written without spaces between the words, with full stops of its own.
pub fn unspaced(language: &str) -> bool {
    ["zh", "ja"].contains(&language)
}

/// Small words that each language uses all the time.
const COMMON: [(&str, &str); 9] = [
    ("en", "the and is are to of in it that this for with you not was have from on be i can an at has will"),
    ("de", "der die das und ist sind nicht ein eine zu den mit für auf es ich im dem von sie wird auch wenn wurde noch"),
    ("fr", "le la les et est des une un du pas que pour dans vous je il sur avec ce sont en qui au cette aux mais ne"),
    ("it", "il di che è la e un una per non sono con del della le si i ho questo gli nel ma anche hai lo"),
    ("es", "el de que y la los en un una es no se por con para las del está lo más pero he su son al"),
    ("pt", "o de que e a os em um uma é não se por com para as do da está mais mas eu no na são foi você"),
    ("nl", "de het een en is van niet dat ik in te op zijn met voor je er maar ook wordt aan die nog bij"),
    ("pl", "i w nie na się jest to że z do jak są tego dla ale po czy przez o tylko już od oraz które"),
    ("vi", "và là của không có được cho các một trong bạn tôi này đã với những để khi người đó thì"),
];

/// The language a text is written in, by its letters and its small words;
/// `None` where it is too short to say.
pub fn detect(text: &str) -> Option<&'static str> {
    let count = |of: &[std::ops::RangeInclusive<char>]| text.chars().filter(|c| of.iter().any(|r| r.contains(c))).count();
    let letters = text.chars().filter(|c| c.is_alphabetic()).count();
    let (kana, han) = (count(&['\u{3040}'..='\u{30ff}']), count(&['\u{4e00}'..='\u{9fff}', '\u{3400}'..='\u{4dbf}']));
    for (language, signs) in [
        ("ja", if kana > 0 { kana + han } else { 0 }),
        ("zh", han),
        ("ko", count(&['\u{ac00}'..='\u{d7af}', '\u{1100}'..='\u{11ff}'])),
        ("ar", count(&['\u{0600}'..='\u{06ff}'])),
        ("el", count(&['\u{0370}'..='\u{03ff}'])),
    ] {
        // Names and commands in Latin letters stand in every text.
        if signs * 4 > letters.max(1) {
            return Some(language);
        }
    }
    let text = text.to_lowercase();
    let words: Vec<&str> = text.split(|c: char| !c.is_alphabetic() && c != '\'').filter(|w| !w.is_empty()).collect();
    let mut found: Vec<(usize, &'static str)> = COMMON
        .iter()
        .map(|(language, common)| {
            let common: Vec<&str> = common.split(' ').collect();
            // Letters that only one of them has.
            let own = match *language {
                "de" => "ßäöü",
                "pl" => "ąęłńśźżć",
                "vi" => "ăơưđạảấầẩậắằặẹẻẽếềểệỉịọỏốồổộớờởợụủứừửữựỳỹ",
                "es" => "ñ¿¡",
                "pt" => "ãõ",
                "fr" => "çœêèàù",
                _ => "",
            };
            let own = text.chars().filter(|c| own.contains(*c)).count();
            (words.iter().filter(|w| common.contains(w)).count() * 2 + own, *language)
        })
        .collect();
    found.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    let (best, next) = (found[0], found[1]);
    // "in" alone tells nothing.
    (best.0 >= 3 && best.0 > next.0).then_some(best.1)
}

/// Words whose full stop ends no sentence.
pub fn shortened(word: &str) -> bool {
    const SHORT: &str = "mr mrs ms dr prof st vs etc approx no nr fig vol inc ltd jan feb mar apr jun jul aug sep sept oct nov dec \
        bzw ca usw evtl ggf inkl exkl vgl abs art bspw sog std min max tel str hr fr \
        cf env ex mme mlle av p pp ecc sig dott pag avv sr sra srta dra ud uds ej núm pág \
        bv blz enz mevr dhr ong resp np tzn itd itp ul godz tys mln al ed";
    let word = word.trim_end_matches('.').to_lowercase();
    SHORT.split_whitespace().any(|s| s == word)
}

pub struct Phrases {
    pub dot: &'static str,
    code: &'static str,
    table: &'static str,
}

impl Phrases {
    pub fn code(&self, language: &str, lines: usize) -> String {
        let mut text = self.code.replace("{n}", &lines.to_string());
        if language.is_empty() {
            for name in ["{l}-", "{l} ", " {l}", "{l}の", "{l}"] {
                text = text.replace(name, "");
            }
        }
        let text = text.replace("{l}", language);
        let mut chars = text.chars();
        chars.next().map_or_else(String::new, |c| c.to_uppercase().collect::<String>() + chars.as_str())
    }

    pub fn table(&self, rows: usize) -> String {
        self.table.replace("{n}", &rows.to_string())
    }
}

pub fn phrases(language: &str) -> Phrases {
    let (dot, code, table) = match language {
        "ar" => ("نقطة", "شيفرة {l} على الشاشة، عدد الأسطر {n}.", "جدول على الشاشة، عدد الصفوف {n}."),
        "de" => ("Punkt", "{l}-Code auf dem Bildschirm, {n} Zeilen.", "Eine Tabelle auf dem Bildschirm, {n} Zeilen."),
        "el" => ("τελεία", "Κώδικας {l} στην οθόνη, {n} γραμμές.", "Ένας πίνακας στην οθόνη, {n} γραμμές."),
        "es" => ("punto", "Código {l} en la pantalla, {n} líneas.", "Una tabla en la pantalla, {n} filas."),
        "fr" => ("point", "Du code {l} à l'écran, {n} lignes.", "Un tableau à l'écran, {n} lignes."),
        "it" => ("punto", "Codice {l} sullo schermo, {n} righe.", "Una tabella sullo schermo, {n} righe."),
        "ja" => ("ドット", "画面に{l}のコードがあります。{n}行です。", "画面に表があります。{n}行です。"),
        "ko" => ("점", "화면에 {l} 코드가 있습니다. {n}줄입니다.", "화면에 표가 있습니다. {n}행입니다."),
        "nl" => ("punt", "{l}-code op het scherm, {n} regels.", "Een tabel op het scherm, {n} rijen."),
        "pl" => ("kropka", "Kod {l} na ekranie, liczba linii: {n}.", "Tabela na ekranie, liczba wierszy: {n}."),
        "pt" => ("ponto", "Código {l} na tela, {n} linhas.", "Uma tabela na tela, {n} linhas."),
        "vi" => ("chấm", "Mã {l} trên màn hình, {n} dòng.", "Một bảng trên màn hình, {n} hàng."),
        "zh" => ("点", "屏幕上有{l}代码，共{n}行。", "屏幕上有一个表格，共{n}行。"),
        _ => ("dot", "{l} code on the screen, {n} lines.", "A table on the screen, {n} rows."),
    };
    Phrases { dot, code, table }
}

/// What a person calls the language after a fence; empty where it says
/// nothing.
pub fn code(name: &str) -> &str {
    match name.to_lowercase().as_str() {
        "rs" | "rust" => "Rust",
        "js" | "jsx" | "mjs" | "cjs" | "javascript" => "JavaScript",
        "ts" | "tsx" | "typescript" => "TypeScript",
        "py" | "python" => "Python",
        "rb" | "ruby" => "Ruby",
        "go" | "golang" => "Go",
        "java" => "Java",
        "kt" | "kotlin" => "Kotlin",
        "swift" => "Swift",
        "c" | "h" => "C",
        "cpp" | "c++" | "cc" | "hpp" => "C plus plus",
        "cs" | "csharp" | "c#" => "C sharp",
        "php" => "PHP",
        "sql" => "SQL",
        "html" | "xml" | "svg" => "HTML",
        "css" | "scss" => "CSS",
        "json" | "jsonc" | "jsonl" => "JSON",
        "yaml" | "yml" => "YAML",
        "toml" => "TOML",
        "sh" | "bash" | "zsh" | "fish" | "shell" | "console" => "Shell",
        "ps1" | "powershell" | "pwsh" => "PowerShell",
        "" | "text" | "txt" | "plain" | "plaintext" | "output" | "log" => "",
        _ => name,
    }
}
