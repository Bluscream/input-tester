#!/usr/bin/env bash
# Builds the Linux release assets from one compile: the bare binary, the AppImage and the .deb,
# plus SHA256SUMS, into the given folder (default: dist/).
#
# Build paths are remapped (`--remap-path-prefix`), so the binaries do not embed the builder's
# home or checkout paths: $CARGO_HOME becomes /cargo, the repository /build.
#
# Usage: scripts/build-linux-release.sh [out-dir]
set -euo pipefail

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
out=${1:-$repo/dist}
cargo_home=${CARGO_HOME:-$HOME/.cargo}
cd "$repo"

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
[[ -n $version ]] || { echo "no version in Cargo.toml" >&2; exit 1; }

# Appended to any RUSTFLAGS already set. Cargo config cannot expand $CARGO_HOME, hence here.
export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }--remap-path-prefix=$cargo_home=/cargo --remap-path-prefix=$repo=/build"

npx tauri build --no-bundle
mkdir -p "$out"
# The bare binary before bundling: `tauri bundle` patches the bundle type into it in place.
cp src-tauri/target/release/input-tester "$out/input-tester-linux-x64"
npx tauri bundle --bundles appimage,deb
cp "src-tauri/target/release/bundle/appimage/Input Tester_${version}_amd64.AppImage" \
    "$out/input-tester-linux-x64.AppImage"
cp "src-tauri/target/release/bundle/deb/Input Tester_${version}_amd64.deb" \
    "$out/input-tester_${version}_amd64.deb"
chmod +x "$out/input-tester-linux-x64" "$out/input-tester-linux-x64.AppImage"
(cd "$out" && sha256sum input-tester* > SHA256SUMS)
echo "built $version into $out"
