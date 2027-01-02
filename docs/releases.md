# Releases

What changed in each version is in the [changelog](../CHANGELOG.md).

Release binaries come from [`release.yml`](../.github/workflows/release.yml), which runs on every pushed `v*` tag (and when a release is published, or by hand for an existing tag). It builds for x86_64 and aarch64 Linux (glibc 2.35+, plus a static x86_64 musl build), x86_64 and aarch64 macOS, and x86_64 Windows, then uploads each archive and its `.sha256` file to the tag's release. It creates the release if it is missing and never changes existing release notes. To give a release cut from this machine a binary for it before CI finishes:

```bash
git checkout v0.27.3 && cargo build --release
scripts/upload-release-asset.sh v0.27.3    # needs gh, logged in; the release must exist
```

The script packages `target/release/meccha` as `meccha-<version>-<host-triple>.tar.gz` with a `.sha256` file; the workflow later replaces both with its own build.

The installers of the desktop app come from [`desktop.yml`](../.github/workflows/desktop.yml) on the same tags; see [`desktop/README.md`](../desktop/README.md#package).
