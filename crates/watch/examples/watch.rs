//! `cargo run -p meccha-watch --example watch -- FILE [SECOND FILE] [start=S] [end=S] [other=S] [fps=N] [crop=X,Y,W,H] [size=N] [out=SHEET.png]`
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut files, mut options, mut out) = (Vec::new(), meccha_watch::Options::default(), None);
    for arg in &args {
        match arg.split_once('=') {
            Some(("start", v)) => options.start = v.parse().ok(),
            Some(("end", v)) => options.end = v.parse().ok(),
            Some(("other", v)) => options.other_start = v.parse().ok(),
            Some(("fps", v)) => options.fps = v.parse().ok(),
            Some(("size", v)) => options.size = v.parse().ok(),
            Some(("crop", v)) => options.crop = v.split(',').filter_map(|n| n.parse().ok()).collect::<Vec<u32>>().try_into().ok(),
            Some(("out", v)) => out = Some(v.to_string()),
            _ => files.push(std::path::Path::new(arg)),
        }
    }
    let begun = std::time::Instant::now();
    let report = match files[..] {
        [file] => meccha_watch::watch(file, &options),
        [reference, result] => meccha_watch::compare(reference, result, &options),
        _ => Err("give one file, or a reference and a result".into()),
    };
    match report {
        Ok(r) => {
            println!("{}", r.text);
            if let (Some(png), Some(path)) = (r.picture, out) {
                std::fs::write(path, png).unwrap();
            }
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
    eprintln!("({:.2} s)", begun.elapsed().as_secs_f64());
}
