//! Paints a scene described as data, for models that cannot paint by hand.
//!
//! A model knows what a thing looks like and can place shapes, but filled
//! shapes are not a painting. Here every form is a surface: it takes light
//! from one side, folds, catches highlights, darkens at its rim in its own
//! color and throws a shadow on what lies below. It is painted large and
//! reduced to the true size, then held to a number of colors, so the same
//! scene format serves a 32-pixel sprite and a full illustration. Materials
//! can be taken from a real picture, and [`trace`] turns a real picture
//! into a scene, to see how it is built and to start from.

mod finish;
mod mask;
mod scene;
mod plan;
mod trace;

pub use scene::{paint, Painted};
pub use plan::number;
pub use trace::{detail, largest_share, layers, trace};

pub(crate) type Rgb = [f32; 3];

/// Opens a picture and gives it as RGBA; an animation gives its first frame.
pub(crate) fn open(path: &std::path::Path) -> Result<image::RgbaImage, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    image::load_from_memory(&bytes).map(|i| i.to_rgba8()).map_err(|e| format!("{} is not a picture that can be read: {e}", path.display()))
}

pub(crate) fn hex(text: &str) -> Option<[u8; 4]> {
    let t = text.trim().trim_start_matches('#');
    let n = |i: usize| u8::from_str_radix(t.get(i..i + 2)?, 16).ok();
    match t.len() {
        3 if t.is_ascii() => {
            let d = |i: usize| u8::from_str_radix(t.get(i..i + 1)?, 16).ok().map(|v| v * 17);
            Some([d(0)?, d(1)?, d(2)?, 255])
        }
        6 if t.is_ascii() => Some([n(0)?, n(2)?, n(4)?, 255]),
        8 if t.is_ascii() => Some([n(0)?, n(2)?, n(4)?, n(6)?]),
        _ => None,
    }
}

pub(crate) fn luma(c: Rgb) -> f32 {
    0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]
}

/// The tones a picture's area uses, dark to light, thinned to at most eight.
pub(crate) fn ramp_of(colors: &mut Vec<Rgb>) -> Vec<Rgb> {
    if colors.is_empty() {
        return Vec::new();
    }
    colors.sort_by(|a, b| luma(*a).total_cmp(&luma(*b)));
    let steps = if colors.len() < 12 { 3 } else { 7 };
    let n = colors.len();
    let mut out: Vec<Rgb> = Vec::new();
    for i in 0..steps {
        // The mean around each step, so one odd pixel makes no tone; the
        // ends stay close to the darkest and lightest there are.
        let mid = i as f32 / (steps - 1) as f32 * (n - 1) as f32;
        let wide = (n as f32 / steps as f32 * if i == 0 || i == steps - 1 { 0.12 } else { 0.3 }).min(n as f32 / 2.0);
        let (from, to) = ((mid - wide).max(0.0) as usize, ((mid + wide).ceil() as usize + 1).min(n));
        let part = &colors[from.min(n - 1)..to];
        let mean = |k: usize| part.iter().map(|c| c[k]).sum::<f32>() / part.len() as f32;
        out.push([mean(0), mean(1), mean(2)]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    struct Dir(std::path::PathBuf);
    impl Dir {
        fn new(name: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("meccha-paint-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn light(p: &image::Rgba<u8>) -> f32 {
        luma([p[0] as f32, p[1] as f32, p[2] as f32])
    }

    #[test]
    fn a_form_is_lit_from_its_side_and_shades_what_lies_below() {
        let scene = json!({"size": [60, 60], "background": "#c0c0c0", "smooth": true, "forms": [{"material": "#806040", "ellipse": [28, 28, 16, 16], "edge": 0.0, "round": 1.0, "depth": 12, "shadow": 0.6}]});
        let img = paint(&scene, Path::new(".")).unwrap().image;
        assert!(light(img.get_pixel(18, 18)) > light(img.get_pixel(38, 38)) + 15.0);
        assert!(light(img.get_pixel(40, 42)) < light(img.get_pixel(12, 14)) - 8.0, "it throws a shadow away from the light");
        assert_eq!(img.get_pixel(2, 2).0, [192, 192, 192, 255]);
    }

    #[test]
    fn small_pictures_come_out_as_pixels_and_exact_ones_stay_exact() {
        let scene = json!({"size": [24, 24], "colors": 12, "materials": {"m": ["#201030", "#8050a0", "#f0d0ff"]}, "forms": [
            {"name": "body", "material": "m", "shape": "4,4 20,5 19,20 5,19"},
            {"name": "eye", "at": [10, 10], "pixels": ["ab", ".a"], "key": {"a": "#ff0000", "b": "#00ff00"}},
            {"name": "off", "material": "m", "ellipse": [90, 90, 4, 4]}]});
        let done = paint(&scene, Path::new(".")).unwrap();
        assert!(done.image.pixels().all(|p| p[3] == 0 || p[3] == 255), "no half-transparent rim");
        let colors: std::collections::HashSet<_> = done.image.pixels().filter(|p| p[3] > 0).collect();
        assert!(colors.len() <= 12 && colors.len() > 5, "{}", colors.len());
        assert_eq!((done.image.get_pixel(10, 10).0, done.image.get_pixel(11, 11).0), ([255, 0, 0, 255], [255, 0, 0, 255]));
        assert!(done.notes.iter().any(|n| n.contains("\"off\" is outside")), "{:?}", done.notes);
    }

    #[test]
    fn a_large_picture_is_smooth_and_folds_strands_and_lights_change_it() {
        let form = |more: serde_json::Value| {
            let mut f = json!({"material": "#5577aa", "shape": [[30, 30], [270, 36], [264, 210], [36, 204]]});
            f.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            paint(&json!({"size": [300, 240], "forms": [f]}), Path::new(".")).unwrap().image
        };
        let plain = form(json!({}));
        assert!(plain.pixels().any(|p| p[3] > 0 && p[3] < 255));
        for more in [json!({"folds": [{"line": [[90, 60], [150, 180]], "width": 9}]}), json!({"lights": [{"at": [120, 90], "size": [27, 18]}]}), json!({"strands": {"from": [150, 0], "width": 3, "length": 120}}), json!({"grain": 0.1})] {
            assert!(form(more.clone()) != plain, "{more}");
        }
    }

    #[test]
    fn a_real_picture_opens_as_a_scene_that_paints_nearly_the_same() {
        let d = Dir::new("trace");
        let scene = json!({"size": [48, 90], "colors": 40, "forms": [
            {"material": "#3a4a7a", "shape": [[14, 45], [34, 45], [38, 86], [10, 86]]},
            {"material": "#b04030", "shape": [[12, 26], [36, 26], [36, 50], [12, 50]]},
            {"material": "#f0b890", "ellipse": [24, 16, 10, 12]},
            {"at": [20, 14], "pixels": ["111..111", "121..121", "111..111"], "key": {"1": "#101010", "2": "#ffffff"}}]});
        let real = paint(&scene, &d.0).unwrap().image;
        real.save(d.0.join("real.png")).unwrap();
        let traced = trace(&d.0.join("real.png"), None).unwrap();
        assert!((3..=30).contains(&traced["forms"].as_array().unwrap().len()), "{}", traced["forms"]);
        let again = paint(&traced, &d.0).unwrap().image;
        assert_eq!(again.dimensions(), real.dimensions());
        let (mut off, mut all) = (0.0, 0.0f32);
        for (a, b) in real.pixels().zip(again.pixels()).filter(|(a, _)| a[3] > 0) {
            all += 1.0;
            off += (b[3] == 0 || (light(a) - light(b)).abs() > 45.0) as u8 as f32;
        }
        assert!(off / all < 0.12, "{off} of {all}");
        // Every pixel is there to read and to redraw, as tones of its material.
        assert!(traced["forms"].as_array().unwrap().iter().all(|f| f["pixels"].is_array()) && traced["materials"].as_object().unwrap().len() >= 3, "{traced}");
        let own = json!({"size": [4, 2], "materials": {"m": ["#100000", "#800000", "#ff0000"]}, "forms": [{"material": "m", "at": [1, 0], "pixels": ["02", ".1"]}]});
        let img = paint(&own, &d.0).unwrap().image;
        assert_eq!((img.get_pixel(1, 0)[0], img.get_pixel(2, 0)[0], img.get_pixel(1, 1)[3], img.get_pixel(2, 1)[0]), (0x10, 0xff, 0, 0x80));
        assert!(paint(&json!({"size": [4, 2], "forms": [{"name": "eye", "material": "#fff", "pixels": ["x"]}]}), &d.0).err().unwrap().contains("\"eye\": 'x' is not a tone"));
        // Its materials can be used in another picture.
        let other = json!({"size": [20, 20], "materials": {"red": {"from": "real.png", "region": [16, 32, 16, 12]}}, "forms": [{"material": "red", "ellipse": [10, 10, 8, 8]}, {"picture": "real.png", "region": [20, 14, 3, 3], "at": [1, 1]}]});
        let img = paint(&other, &d.0).unwrap().image;
        let p = img.get_pixel(10, 10);
        assert!(p[0] > p[2] + 40, "{p:?}");
        assert_eq!(img.get_pixel(2, 2), real.get_pixel(21, 15));
    }

    #[test]
    fn what_is_wrong_is_said_with_the_form_it_is_in() {
        let bad = |f: serde_json::Value| paint(&json!({"size": [20, 20], "forms": [f]}), Path::new(".")).err().unwrap();
        assert!(bad(json!({"name": "hat", "material": "felt", "ellipse": [5, 5, 3, 3]})).starts_with("\"hat\": there is no material"));
        assert!(bad(json!({"material": "#fff"})).contains("needs one of shape"));
        assert!(bad(json!({"pixels": ["x"], "key": {}})).contains("no color for 'x'"));
        assert!(paint(&json!({"size": [90000, 2], "forms": []}), Path::new(".")).is_err());
        assert!(paint(&json!([]), Path::new(".")).is_err());
        assert!(trace(Path::new("/nowhere.png"), None).is_err());
        assert!(layers(Path::new("/nowhere.png"), "a").is_err());
    }

    #[test]
    fn a_real_picture_opens_as_layers_that_take_a_new_shape_and_color() {
        let d = Dir::new("layers");
        let real = json!({"size": [40, 60], "forms": [
            {"material": ["#223355", "#5577aa", "#bbccee"], "shape": [[8, 24], [32, 24], [34, 56], [6, 56]], "sharp": true},
            {"material": ["#7a4030", "#f0b090", "#fff0e0"], "ellipse": [20, 14, 10, 11]},
            {"at": [15, 13], "pixels": ["kkk", "kwk", "kkk"], "key": {"k": "#101830", "w": "#ffffff"}}]});
        let real = paint(&real, &d.0).unwrap().image;
        let file = d.0.join("real.png");
        real.save(&file).unwrap();
        let mut scene = layers(&file, "a").unwrap().unwrap();
        let after: Vec<usize> = scene["forms"].as_array().unwrap().iter().enumerate().filter(|(_, f)| f["as"]["picture"] == "a").map(|(i, _)| i).collect();
        assert!(after.len() >= 2 && scene["forms"].to_string().len() < 4_000, "{scene}");
        assert!((0.4..0.95).contains(&largest_share(&scene)) && largest_share(&json!({"forms": []})) == 1.0, "{}", largest_share(&scene));
        // As it is, it paints the real one.
        let again = paint(&scene, Path::new("/")).unwrap().image;
        let apart = |a: &image::RgbaImage, b: &image::RgbaImage| {
            let on: Vec<_> = a.pixels().zip(b.pixels()).filter(|(a, _)| a[3] > 127).collect();
            on.iter().map(|(a, b)| if b[3] < 128 { 255.0 } else { (0..3).map(|c| (a[c] as f32 - b[c] as f32).abs()).sum::<f32>() / 3.0 }).sum::<f32>() / on.len() as f32
        };
        assert!(apart(&real, &again) < 12.0, "{}", apart(&real, &again));
        // Down to an eye too small to be a part.
        assert!(again.get_pixel(15, 13)[0] < 60 && again.get_pixel(16, 14)[0] > 220, "{:?} {:?}", again.get_pixel(15, 13), again.get_pixel(16, 14));
        // A new outline in a new color is filled whole, light and shade kept.
        let body = &mut scene["forms"][after[0]];
        body["shape"] = json!([[12, 24], [28, 24], [38, 58], [2, 58]]);
        body["material"] = json!(["#200000", "#a02020", "#ffb0a0"]);
        let new = paint(&scene, Path::new("/")).unwrap().image;
        let reds: Vec<[u8; 4]> = (40..56).map(|y| new.get_pixel(20, y).0).collect();
        assert!(reds.iter().all(|p| p[3] == 255 && p[0] > p[2]), "{reds:?}");
        let row: std::collections::HashSet<[u8; 4]> = (8..32).map(|x| new.get_pixel(x, 50).0).collect();
        assert!(row.len() > 3, "flat: {row:?}");
        let plan = paint(&scene, Path::new("/")).unwrap().plan.unwrap();
        assert!(plan.width() > 2 * 40 * 8 && plan.pixels().any(|p| p.0 == [200, 0, 120]));
        // What is flat is told apart from what is finished.
        scene["forms"][after[0]] = json!({"name": "slab", "material": ["#a02020", "#a82828"], "tone": 0.5, "round": 0, "edge": 0, "sharp": true, "shape": [[4, 24], [36, 24], [36, 58], [4, 58]]});
        let slab = paint(&scene, Path::new("/")).unwrap().detail.into_iter().find(|(n, _)| n == "slab").unwrap().1;
        let real = detail(&file);
        assert!(!real.is_empty() && real.iter().all(|r| *r > slab), "{slab} {real:?}");
    }
}
