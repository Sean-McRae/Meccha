//! `paint scene.json out.png` or `paint trace in.png scene.json`.
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let p = std::path::Path::new;
    let done = match &a[..] {
        [t, from, to] if t == "trace" => meccha_paint::trace(p(from), None).map(|s| std::fs::write(to, serde_json::to_string(&s).unwrap()).unwrap()),
        [t, from, to] if t == "layers" => meccha_paint::layers(p(from), "real").map(|s| std::fs::write(to, serde_json::to_string(&s).unwrap()).unwrap()),
        [scene, to] => serde_json::from_slice(&std::fs::read(scene).unwrap()).map_err(|e| e.to_string()).and_then(|v| meccha_paint::paint(&v, p(scene).parent().unwrap())).map(|d| {
            d.image.save(to).unwrap();
            println!("{} forms {:?}", d.forms, d.notes);
            println!("{:?}", d.detail);
            if let Some(plan) = d.plan {
                plan.save(format!("{to}.plan.png")).unwrap();
            }
        }),
        _ => Err("paint scene.json out.png | paint trace in.png scene.json".into()),
    };
    if let Err(e) = done {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
