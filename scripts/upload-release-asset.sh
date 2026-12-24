#!/usr/bin/env bash
# Package the locally built release binary and upload it to the GitHub
# release for <tag>, so a release cut from this machine has a binary for this
# platform before CI finishes (the release workflow later replaces it with its
# own build of the same name).
#
# Usage: scripts/upload-release-asset.sh <tag> [path/to/meccha]
#
# The binary defaults to target/dist/meccha (`cargo build --profile dist`, the
# fully optimized profile CI publishes); build it from the tag first
# (git checkout <tag> && cargo build --profile dist). The release must exist
# (gh release create <tag> ...). Needs gh (logged in), tar, rustc and
# sha256sum or shasum.
set -euo pipefail

die() { echo "error: $*" >&2; exit 1; }

[ $# -ge 1 ] && [ $# -le 2 ] || { echo "usage: $0 <tag> [path/to/meccha]" >&2; exit 2; }
tag=$1
case "$tag" in
  v[0-9]*) ;;
  *) die "the tag must look like v0.9.0 (got '$tag')" ;;
esac
version=${tag#v}
root=$(cd "$(dirname "$0")/.." && pwd)
bin=${2:-$root/target/dist/meccha}

for tool in gh tar rustc; do
  command -v "$tool" >/dev/null 2>&1 || die "$tool is not installed"
done
[ -x "$bin" ] || die "$bin not found; build it first with: cargo build --release"

# The archive is named for the triple the binary was built for: the host's,
# for a plain `cargo build --release`.
target=$(rustc -vV | sed -n 's/^host: //p')
[ -n "$target" ] || die "could not read the host target triple from rustc -vV"

reported=$("$bin" --version 2>/dev/null | head -n 1 || true)
[ "$reported" = "meccha $version" ] ||
  die "$bin --version says '$reported', not 'meccha $version'; check out $tag and rebuild"

if head=$(git -C "$root" rev-parse -q --verify HEAD 2>/dev/null) &&
   tagged=$(git -C "$root" rev-parse -q --verify "$tag^{commit}" 2>/dev/null); then
  [ "$head" = "$tagged" ] || echo "warning: the checkout is not at $tag; uploading the binary as it was built" >&2
fi

cd "$root"
gh release view "$tag" >/dev/null 2>&1 || die "there is no GitHub release $tag yet; create it first (gh release create $tag)"

name="meccha-$version-$target"
archive="$name.tar.gz"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/$name"
cp "$bin" "$work/$name/meccha"
chmod 755 "$work/$name/meccha"
cp "$root/README.md" "$root/LICENSE" "$root/THIRD_PARTY_NOTICES.md" "$work/$name/"
(
  cd "$work"
  COPYFILE_DISABLE=1 tar -czf "$archive" "$name"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$archive" > "$archive.sha256"
  else
    shasum -a 256 "$archive" > "$archive.sha256"
  fi
)
cat "$work/$archive.sha256"
gh release upload "$tag" "$work/$archive" "$work/$archive.sha256" --clobber
echo "Uploaded $archive and $archive.sha256 to $tag"
