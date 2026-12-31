//! Meccha's own pointer on macOS by itself, for the tests on real desktops.

fn main() {
    #[cfg(target_os = "macos")]
    meccha_desk::mac::cursor::run();
}
