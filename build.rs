//! Records the target triple so `meccha update` can pick the release archive
//! built for this binary (Cargo only exposes `TARGET` to build scripts).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    println!("cargo:rustc-env=MECCHA_TARGET={target}");
}
