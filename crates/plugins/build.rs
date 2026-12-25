//! Meccha's own plugins (`plugins/` in the repository) go into the program,
//! so they are there without the repository and without the internet.

use std::path::{Path, PathBuf};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    all.sort();
    for path in all {
        if path.is_dir() { files(&path, out) } else { out.push(path) }
    }
}

fn main() {
    let repo = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..").canonicalize().unwrap();
    println!("cargo:rerun-if-changed={}", repo.join("plugins").display());
    let mut found = Vec::new();
    files(&repo.join("plugins"), &mut found);
    let rows: String = found.iter().map(|p| {
        println!("cargo:rerun-if-changed={}", p.display());
        let name = p.strip_prefix(&repo).unwrap().to_string_lossy().replace('\\', "/");
        format!("({name:?}, include_bytes!({:?})),\n", p.to_string_lossy())
    }).collect();
    let to = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("bundled.rs");
    std::fs::write(to, format!("const FILES: &[(&str, &[u8])] = &[\n{rows}];\n")).unwrap();
}
