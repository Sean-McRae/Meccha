//! Who works on a screen of an agent's own, by itself, for the tests on real
//! desktops.

fn main() {
    #[cfg(windows)]
    meccha_desk::own::helper();
}
