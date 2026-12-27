//! pages FILE OUT.html [N,N…]: the pages of an Office file as a page for a
//! browser, and what they lack.

use meccha_office::{docs, slides, Book, Zip};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let bytes = std::fs::read(&args[1]).expect("the file");
    let zip = Zip::parse(&bytes).expect("an Office file");
    let wanted: Vec<usize> = args.get(3).map(|w| w.split(',').filter_map(|n| n.parse().ok()).collect()).unwrap_or_else(|| (1..=12).collect());
    let drawing = if zip.has("ppt/presentation.xml") {
        slides::draw(&zip, &wanted)
    } else if zip.has("xl/workbook.xml") {
        Book::open(&zip).map(|b| {
            let all: Vec<(usize, usize)> = b.sheets.iter().enumerate().flat_map(|(i, s)| (0..s.pages.len()).map(move |p| (i, p))).collect();
            b.draw(&wanted.iter().filter_map(|n| all.get(n - 1).copied()).collect::<Vec<_>>())
        })
    } else {
        docs::draw(&zip)
    }
    .expect("a drawing");
    std::fs::write(&args[2], &drawing.html).expect("written");
    for m in drawing.missing {
        println!("not shown: {m}");
    }
}
