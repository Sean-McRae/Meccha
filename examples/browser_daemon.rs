//! The browser's HTTP API on a loopback port, for other clients:
//! `cargo run -p meccha-browser --example browser_daemon -- 8811` serves
//! 127.0.0.1:8811 (the environment configures the browser: MECCHA_BROWSER_DATA_DIR, MECCHA_BROWSER_HEADLESS, MECCHA_BROWSER_PROFILE_DIR,
//! MECCHA_BROWSER_PROXY, MECCHA_BROWSER_EXTRA_CHROME_ARGS, ...). Opt-in: nothing in Meccha
//! listens on a port unless this is run.

#[tokio::main]
async fn main() -> std::io::Result<()> {
    // The port is the first numeric argument.
    let port: u16 = std::env::args().skip(1).find_map(|a| a.parse().ok()).unwrap_or(8811);
    meccha::browser::control::http::run_daemon(port).await
}
