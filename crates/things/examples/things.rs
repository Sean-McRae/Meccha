//! `things FILE [RESULT] [out=PICTURE.png] [view=PICTURE.png] [part=NAME] [up=z] [from=x,y,z to=x,y,z angle=40] [seconds=30]`
use meccha_things::{compare, measure, Look, Options};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (named, files): (Vec<&String>, Vec<&String>) = args.iter().partition(|a| a.contains('='));
    let get = |key: &str| named.iter().find_map(|a| a.strip_prefix(key)?.strip_prefix('='));
    let point = |key: &str| get(key).map(|p| p.split(',').map(|v| v.parse().unwrap()).collect::<Vec<f64>>()).map(|p| [p[0], p[1], p[2]]);
    let options = Options {
        camera: point("from").map(|from| Look { from, to: point("to"), angle: get("angle").map_or(40.0, |a| a.parse().unwrap()), aspect: 16.0 / 9.0 }),
        up: get("up").and_then(|u| u.chars().next()),
        part: get("part").map(str::to_string),
        seconds: get("seconds").map_or(30.0, |s| s.parse().unwrap()),
        ..Options::default()
    };
    let start = std::time::Instant::now();
    let report = match files[..] {
        [a] => measure(a.as_ref(), &options),
        [a, b] => compare(a.as_ref(), b.as_ref(), &options),
        _ => Err("give a file and, to compare, a second one".into()),
    };
    match report {
        Ok(r) => {
            if let (Some(png), Some(path)) = (&r.view, get("view")) {
                std::fs::write(path, png).unwrap();
            }
            println!("{}\n[{:.2} s, likeness {:.3}]", r.text, start.elapsed().as_secs_f64(), r.likeness);
            if let (Some(png), Some(path)) = (r.picture, get("out")) {
                std::fs::write(path, png).unwrap();
            }
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
