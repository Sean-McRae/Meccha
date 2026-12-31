# Install Meccha

There are two ways to use Meccha, and both can be installed side by side: the
desktop app, and the program for the terminal. They share configuration,
permissions, skills and saved chats.

## Desktop app

To install it, download the file for your computer from the [latest release](https://github.com/Sean-McRae/Meccha/releases/latest):

- **Windows**: `Meccha-<version>-win-x64.exe`. Open it; it installs and starts by itself. Windows may say that it does not know the publisher, because the installer is not signed: **More info**, then **Run anyway**.
- **macOS**: `Meccha-<version>-mac-x64.dmg`. Open it and drag Meccha into Applications. The first start is refused for the same reason: allow it in System Settings under **Privacy & Security**.
- **Linux**: `Meccha-<version>-linux-x86_64.AppImage`. Make it executable, then open it.

Do this only with a file from the page above. There is a `.zip` or `.tar.gz` of each as well.

What it asks the first time is under [Desktop app](desktop-app.md#the-first-start).

To build it from source, see [`desktop/README.md`](../desktop/README.md): put a built `meccha` in `desktop/vendor/`, then `npm ci && npm start` (or `npm run dist`). Set `MECCHA_BIN` to use another binary. CI builds installers for all three platforms in `.github/workflows/desktop.yml` on every `v*` tag.

## Terminal

Download the archive for your computer from the [latest release](https://github.com/Sean-McRae/Meccha/releases/latest), unpack it, and put the program in a folder on your `PATH`:

| Computer | Archive |
| --- | --- |
| Windows 10 and 11 | `meccha-<version>-x86_64-pc-windows-msvc.zip` |
| macOS with Apple Silicon | `meccha-<version>-aarch64-apple-darwin.tar.gz` |
| macOS with Intel | `meccha-<version>-x86_64-apple-darwin.tar.gz` |
| Linux, x86_64 | `meccha-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| Linux, ARM | `meccha-<version>-aarch64-unknown-linux-gnu.tar.gz` |
| Linux with an older system (glibc before 2.35) or musl | `meccha-<version>-x86_64-unknown-linux-musl.tar.gz` |

On Linux and macOS, for example:

```bash
tar -xzf meccha-*.tar.gz
mkdir -p ~/.local/bin && cp meccha-*/meccha ~/.local/bin/
meccha --version
```

Each archive has a `.sha256` file beside it to check the download against. The
macOS files of a release are built last and can appear some hours after the others.

Then [connect a model](providers.md).

### Windows

Meccha runs natively on Windows 10 and 11 (x86_64); WSL is not needed.

- Commands run in Git Bash when [Git for Windows](https://git-scm.com/download/win) is installed, else in PowerShell 7 or the Windows PowerShell every machine has. The model is told which. Set `MECCHA_SHELL` to the full path of a `bash.exe`, `pwsh.exe` or `powershell.exe` to choose. With PowerShell, only the plainest commands can be covered by "don't ask again"; the rest ask each time.
- Settings are in `%APPDATA%\meccha`, those of the terminal and of the app. Files that hold secrets are readable by you alone.
- Use Windows Terminal or any terminal that knows ANSI colors.

## Update

```bash
meccha update            # download and install the latest release (seconds)
meccha update --source   # build the local checkout instead
```

`meccha update` reads the latest GitHub release, downloads the prebuilt archive for this binary's target triple (`meccha-<version>-<target>.tar.gz`, `.zip` on Windows), checks its SHA-256 against the published `.sha256` file and GitHub's own asset digest, makes sure the new binary runs (`--version`), and swaps it in atomically, through a `mech` symlink too. If Meccha is already current, it says so after one request. On glibc Linux, the static musl build is the fallback when the glibc build is missing or will not run on an older system.

Unauthenticated GitHub API calls are limited to 60 an hour per IP address. Set `GITHUB_TOKEN` (or `GH_TOKEN`) to raise the limit. The token is only ever sent to `api.github.com` over HTTPS and is never printed. `MECCHA_UPDATE_URL` points the update at another endpoint that answers like GitHub's `releases/latest` API, such as a mirror or a fork.

If there is no build for the platform, the machine is offline, or the rate limit is used up, `meccha update` explains why in one line and suggests `meccha update --source`. That runs `cargo build --release` in the checkout the binary was built from (or in `--source DIR`, or `MECCHA_SOURCE`) and installs the result. It builds the checkout as it is, and prints the branch and commit first, so check out a release tag (`git checkout v0.10.0`) to build a release.

## Build from source

You need a recent stable Rust toolchain (tested with Rust 1.100.1). On Windows, install Rust from [rustup.rs](https://rustup.rs) and the C++ part of the Visual Studio Build Tools; the program is then `target\release\meccha.exe`.

```bash
cargo build --release
./target/release/meccha --help
```

The `release` profile is tuned to build fast (incremental, no cross-crate LTO): a rebuild after an edit takes well under a minute. Distributed binaries use `cargo build --profile dist` (output in `target/dist/`), which keeps whole-program optimization and takes about 10 minutes.

Install on your `PATH`:

```bash
cargo install --path .
```

Add a short `mech` shortcut (optional):

```bash
ln -s ~/.cargo/bin/meccha ~/.cargo/bin/mech
```
