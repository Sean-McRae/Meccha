use super::*;

fn plain(text: &str) -> Run {
    Run { text: text.into(), ..Run::default() }
}

fn code(text: &str) -> Run {
    Run { text: text.into(), code: true, ..Run::default() }
}

fn block(kind: Kind, runs: Vec<Run>) -> Block {
    Block { kind, runs, ..Block::default() }
}

fn say(runs: Vec<Run>) -> Vec<String> {
    sentences(&[block(Kind::Text, runs)], Some("en"), false).into_iter().map(|s| s.say).collect()
}

#[test]
fn sentences_end_where_a_person_would_stop() {
    let text = "Dr. Smith wrote it, e.g. in May. Is it 3.5 or more? \"Yes!\" he said. It took 1.2 s…";
    assert_eq!(say(vec![plain(text)]), ["Dr. Smith wrote it, e.g. in May.", "Is it 3.5 or more?", "\"Yes!\" he said.", "It took 1.2 s…"]);
    let german = |text: &str| sentences(&[block(Kind::Text, vec![plain(text)])], Some("de"), false).into_iter().map(|s| s.say).collect::<Vec<_>>();
    assert_eq!(german("Am 3. Mai kam z. B. Anna. Dann war Ruhe."), ["Am 3. Mai kam z. B. Anna.", "Dann war Ruhe."]);
    let chinese = sentences(&[block(Kind::Text, vec![plain("测试通过了。要继续吗？好的")])], None, false);
    assert_eq!(chinese.iter().map(|s| (s.from, s.to, s.language)).collect::<Vec<_>>(), [(0, 6, "zh"), (6, 11, "zh"), (11, 13, "zh")]);
}

#[test]
fn what_is_marked_is_what_is_said() {
    // An emoji is two in JavaScript, a letter with a dash one.
    let runs = vec![plain("Grün 🦊. See "), code("src/app.rs"), plain(" first.")];
    let text = "Grün 🦊. See src/app.rs first.";
    let found = sentences(&[block(Kind::Text, runs)], Some("en"), false);
    let units: Vec<u16> = text.encode_utf16().collect();
    let shown: Vec<String> = found.iter().map(|s| String::from_utf16(&units[s.from..s.to]).unwrap()).collect();
    assert_eq!(shown, ["Grün 🦊.", "See src/app.rs first."]);
    assert_eq!(found[1].say, "See app dot R S first.");
}

#[test]
fn names_are_said_as_a_person_says_them() {
    for (shown, said) in [
        ("getUserName()", "get User Name"),
        ("MAX_RETRIES", "MAX RETRIES"),
        ("--no-persist", "no persist"),
        ("std::fs::read", "std fs read"),
        ("C:\\Users\\me\\notes.txt", "notes dot T X T"),
        ("crates/voice/src/lib.rs:293", "lib dot R S"),
        ("7b26f9d8", "7 B 2 6"),
        ("cargo test -p meccha", "cargo test p meccha"),
        ("0.24.0", "0.24.0"),
        ("package.json", "package dot json"),
        (".env", "dot env"),
    ] {
        assert_eq!(words::code(shown, "dot"), said, "{shown}");
    }
    assert_eq!(words::prose("Look at https://www.example.com/a/b?c=1, and/or (docs/LIVE.md).", "dot"), "Look at example dot com, and/or (LIVE dot M D).");
    assert_eq!(words::prose("It works ✅ → done", "dot").split_whitespace().collect::<Vec<_>>().join(" "), "It works , done");
    assert_eq!(words::prose("Die Endung.Danach 24/7", "Punkt"), "Die Endung.Danach 24/7");
}

#[test]
fn long_code_and_tables_are_named_and_passed_over() {
    let long = Block { kind: Kind::Code, runs: vec![plain("fn a() {}\n\nfn b() {}\n")], code: "rs".into(), row: None };
    let short = Block { kind: Kind::Code, runs: vec![plain("npm install\n")], code: "sh".into(), row: None };
    let said = |blocks: &[Block], language, chosen| sentences(blocks, Some(language), chosen).into_iter().map(|s| s.say).collect::<Vec<_>>();
    assert_eq!(said(&[long.clone(), short], "en", false), ["Rust code on the screen, 2 lines.", "npm install"]);
    assert_eq!(said(&[Block { code: String::new(), ..long.clone() }], "nl", false), ["Code op het scherm, 2 regels."]);
    assert_eq!(said(&[Block { code: String::new(), ..long.clone() }], "ja", false), ["画面にコードがあります。2行です。"]);
    assert_eq!(said(&[long], "en", true), ["fn a", "fn b"]);
    let row = |at, of| Block {
        kind: Kind::Row,
        runs: vec![plain("Lamp"), Run { cell: 1, ..plain("5 ") }, Run { cell: 1, ..code("ms") }],
        row: Some(Row { heads: vec!["Name".into(), "Time".into()], at, of }),
        ..Block::default()
    };
    assert_eq!(said(&[row(0, 2), row(1, 2)], "en", false), ["Lamp, Time: 5 ms.", "Lamp, Time: 5 ms."]);
    let many: Vec<Block> = (0..20).map(|n| row(n, 20)).collect();
    assert_eq!(said(&many, "en", false), ["A table on the screen, 20 rows."]);
    assert_eq!(said(&many, "en", true).len(), 20);
}

#[test]
fn the_language_is_found_block_by_block() {
    for (text, language) in [
        ("The tests are green again, and I have saved your changes.", "en"),
        ("Die Prüfungen sind wieder grün, und ich habe es gespeichert.", "de"),
        ("La fenêtre s'ouvre maintenant, mais le bouton ne fait rien.", "fr"),
        ("Ho trovato due punti in cui l'indirizzo è sbagliato.", "it"),
        ("La ventana ya se abre, pero el botón todavía no hace nada.", "es"),
        ("A janela agora abre, mas o botão ainda não faz nada.", "pt"),
        ("Het venster gaat nu open, maar de knop doet nog steeds niets.", "nl"),
        ("Okno już się otwiera, ale przycisk nadal nic nie robi.", "pl"),
        ("Cửa sổ bây giờ đã mở, nhưng cái nút vẫn chưa làm gì cả.", "vi"),
        ("Το παράθυρο ανοίγει τώρα.", "el"),
        ("窓は開くようになりました。", "ja"),
        ("窗口现在可以打开了。", "zh"),
        ("창은 이제 열립니다.", "ko"),
        ("النافذة تفتح الآن.", "ar"),
    ] {
        assert_eq!(detect(text), Some(language), "{text}");
    }
    assert_eq!(detect("OK"), None);
    let blocks = [block(Kind::Text, vec![plain("Ich habe es gefunden, und es ist nicht schwer.")]), block(Kind::Item, vec![plain("OK")])];
    assert!(sentences(&blocks, None, false).iter().all(|s| s.language == "de"));
}

#[test]
fn nothing_is_too_long_for_one_breath_and_nothing_is_lost() {
    let text = format!("{}, {}.", "word ".repeat(50).trim(), "more ".repeat(60).trim());
    let found = say(vec![plain(&text)]);
    assert!(found.len() > 1 && found.iter().all(|s| s.chars().count() <= LONGEST + 1), "{found:?}");
    assert_eq!(found.join(" ").matches("word").count() + found.join(" ").matches("more").count(), 110);
    let solid = "界".repeat(700);
    assert_eq!(sentences(&[block(Kind::Text, vec![plain(&solid)])], None, false).iter().map(|s| s.say.chars().count()).sum::<usize>(), 700);
    assert!(say(vec![plain(" \n — … ✅")]).is_empty());
}

const REPLY: &str = "# The result

The **tests** are green again. I changed `src/app.rs`, see [the page](https://example.com/a).
It took 3 * 4 minutes.

- First the _parser_ is right.
- Then nothing.

```rust
fn main() {}
let a = 1;
```

| Lamp | Time |
| --- | --- |
| A | 5 ms |

That is all";

#[test]
fn markdown_is_said_without_its_marks() {
    let said: Vec<String> = sentences(&markdown::blocks(REPLY), Some("en"), false).into_iter().map(|s| s.say).collect();
    assert_eq!(
        said,
        [
            "The result.",
            "The tests are green again.",
            "I changed app dot R S, see the page.",
            "It took 3 * 4 minutes.",
            "First the parser is right.",
            "Then nothing.",
            "Rust code on the screen, 2 lines.",
            "A, Time: 5 ms.",
            "That is all.",
        ]
    );
}

/// Letter by letter or in pieces, each sentence comes once and is the same.
#[test]
fn a_reply_is_said_while_it_is_written() {
    let whole: Vec<String> = sentences(&markdown::blocks(REPLY), Some("en"), false).into_iter().map(|s| s.say).collect();
    for size in [1, 3, 7, 40, 1000] {
        let letters: Vec<char> = REPLY.chars().collect();
        let mut reading = markdown::Reading::default();
        let mut said: Vec<String> = Vec::new();
        let mut early = 0;
        for part in letters.chunks(size) {
            said.extend(reading.more(&part.iter().collect::<String>()).into_iter().map(|s| s.say));
            early = said.len();
        }
        said.extend(reading.end().into_iter().map(|s| s.say));
        assert_eq!(said, whole, "in pieces of {size}");
        assert_eq!(early, whole.len() - 1, "only the last one waits for the end");
    }
}
