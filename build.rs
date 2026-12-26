//! Records the target triple so `meccha update` can pick the release archive
//! built for this binary (Cargo only exposes `TARGET` to build scripts).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    println!("cargo:rustc-env=MECCHA_TARGET={target}");
    // Windows gives a program's first thread 1 MB of stack, other systems 8.
    if target.ends_with("windows-msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
}
