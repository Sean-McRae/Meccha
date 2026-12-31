//! Who lets go of what a killed Meccha held, by itself, for the tests on real
//! desktops.

fn main() {
    #[cfg(any(windows, target_os = "macos"))]
    meccha_desk::keeper::run();
}
