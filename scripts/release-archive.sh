#!/usr/bin/env bash
# Builds one release archive, dist/joedocs-$VERSION-$TARGET.tar.gz: the
# binary (checked: its version, and on Linux that it is static), LICENSE,
# README.md, and licenses/ (the vendored browser files', the theme
# palettes' and the Rust crates' notices). The release workflow's binaries
# and release-macos-archive.yml both run it, so an archive added to a
# release later is built as the release's own were.
#
# Needs: TARGET and VERSION set; the toolchain and target installed; on
# Linux musl-gcc; cargo-about on PATH (scripts/licence-notices.sh).
set -euo pipefail
cd "$(dirname "$0")/.."

fail() { echo "::error::$*"; exit 1; }
: "${TARGET:?set TARGET}" "${VERSION:?set VERSION}"

cargo build --release --locked --target "$TARGET"

bin="target/$TARGET/release/joedocs"
printed="$("$bin" --version)"
[ "$printed" = "joedocs $VERSION" ] || fail "$bin --version printed '$printed', not 'joedocs $VERSION'"
if [ "$(uname -s)" = Linux ]; then
    if readelf -lW "$bin" | grep -q INTERP; then fail "$bin has a program interpreter: not static"; fi
    if readelf -dW "$bin" | grep -q NEEDED; then fail "$bin needs shared libraries: not static"; fi
fi

# The Rust crates' licence notices (JD-153 REQ-12):
# dist/licenses/rust-crates.html, for every release target. cargo-about
# fails on a licence about.toml does not accept.
scripts/licence-notices.sh

# No macOS extended attributes (._ files) in the archive.
export COPYFILE_DISABLE=1
name="joedocs-$VERSION-$TARGET"
stage="${RUNNER_TEMP:-$(mktemp -d)}/$name"
mkdir -p "$stage" dist
cp "$bin" LICENSE README.md "$stage/"
# The licence notices of what joedocs embeds: each vendored browser file's
# and theme palette's (JD-141 AMD02-D-04), and the Rust crates' (JD-153
# REQ-12).
mkdir -p "$stage/licenses/themes"
cp src/web/assets/vendor/*.LICENSE "$stage/licenses/"
cp dist/licenses/rust-crates.html "$stage/licenses/"
cp src/web/themes/palettes/*.LICENSE "$stage/licenses/themes/"
tar -czf "dist/$name.tar.gz" -C "$stage" joedocs LICENSE README.md licenses
echo "release-archive: dist/$name.tar.gz"
