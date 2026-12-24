# Testing

```sh
cargo test                                  # everything
cargo test --lib permissions::              # one area
cargo test --test browser browser_input::   # one browser suite
cargo clippy --all-targets
```

- **No accounts or network needed.** Model calls go to a scripted server inside the tests, and pages come from local fixtures.
- **Browser tests** drive a real headless Chrome or Chromium and are skipped when none is installed. They never touch your own browser profile.
- **Sandbox tests** need bubblewrap on Linux and are skipped without it.
- **Interactive work** is also checked by hand in a real terminal, at several widths, before a release.

Tests must not depend on the speed of the machine: wait for the event itself, and use a time limit only to catch a hang.
