//! `cargo run -p meccha-compare --example look -- REFERENCE [MORE REFERENCES] [RESULT] [PICTURE.png]`
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (files, out): (Vec<&String>, Vec<&String>) = args.iter().partition(|a| !a.starts_with("out="));
    let options = meccha_compare::Options::default();
    let report = match files[..] {
        [a] => meccha_compare::measure(a.as_ref(), &options),
        [set, ref all @ ..] if set == "set" => meccha_compare::measure_examples(&all.iter().map(|e| std::path::PathBuf::from(e.as_str())).collect::<Vec<_>>()),
        [a, b] => meccha_compare::compare(a.as_ref(), b.as_ref(), &options),
        [ref examples @ .., result] => meccha_compare::compare_with_examples(&examples.iter().map(|e| std::path::PathBuf::from(e.as_str())).collect::<Vec<_>>(), result.as_ref()),
        _ => Err("give a reference and, to compare, a result".into()),
    };
    match report {
        Ok(r) => {
            println!("{}", r.text);
            if let (Some(png), Some(path)) = (r.picture, out.first()) {
                std::fs::write(path.trim_start_matches("out="), png).unwrap();
            }
        }
        Err(e) => eprintln!("{e}"),
    }
}
