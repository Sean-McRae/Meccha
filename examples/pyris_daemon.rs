//! Pyris's HTTP daemon over the Rust browser stack, for Pyris clients and
//! Pyris's own Python test suite: `cargo run --example pyris_daemon -- 8811`
//! serves 127.0.0.1:8811 (the environment configures the browser exactly as
//! for `pyris_daemon.py`: PYRIS_DATA_DIR, PYRIS_HEADLESS, PYRIS_PROFILE_DIR,
//! PYRIS_PROXY, PYRIS_EXTRA_CHROME_ARGS, ...). Opt-in: nothing in Meccha
//! listens on a port unless this is run.

#[tokio::main]
async fn main() -> std::io::Result<()> {
    // Like `python3 pyris_daemon.py [PORT]`: the first numeric argument.
    let port: u16 = std::env::args().skip(1).find_map(|a| a.parse().ok()).unwrap_or(8811);
    meccha::browser::control::http::run_daemon(port).await
}
