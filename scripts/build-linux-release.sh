#!/usr/bin/env bash
# Builds the Linux release assets from one compile: the bare binary, the AppImage and the .deb,
# plus SHA256SUMS, into the given folder (default: dist/).
#
# Build paths are remapped (`--remap-path-prefix`): $HOME becomes /home/user, the cargo home
# /cargo, the repository /build. The build fails if a produced binary (the bare one, or the one
# inside the AppImage or the .deb) still contains any of those paths (also their real paths)
# or a /run/media or /var/home prefix.
#
# Usage: scripts/build-linux-release.sh [out-dir]
set -euo pipefail

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
out=${1:-$repo/dist}
cd "$repo"

# The cargo home that will actually be used: $CARGO_HOME if it is writable (a read-only shared
# one cannot hold the registry), else ~/.cache/cargo-home if it exists, else ~/.cargo.
pick_cargo_home() {
    local c
    for c in "${CARGO_HOME:-}" "$HOME/.cache/cargo-home"; do
        if [[ -n $c && -d $c && -w $c ]]; then
            echo "$c"
            return
        fi
    done
    echo "$HOME/.cargo"
}
CARGO_HOME=$(pick_cargo_home)
export CARGO_HOME

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
[[ -n $version ]] || { echo "no version in Cargo.toml" >&2; exit 1; }

# rustc applies the last matching remap, so the general home comes first.
home_real=$(realpath "$HOME")
remaps=("--remap-path-prefix=$HOME=/home/user")
[[ $home_real != "$HOME" ]] && remaps+=("--remap-path-prefix=$home_real=/home/user")
remaps+=("--remap-path-prefix=$CARGO_HOME=/cargo" "--remap-path-prefix=$repo=/build")
# The encoded form separates flags by 0x1F, so paths may contain spaces. Cargo ignores RUSTFLAGS
# when it is set: carry over what is there.
flags=()
if [[ -n ${CARGO_ENCODED_RUSTFLAGS:-} ]]; then
    IFS=$'\x1f' read -ra flags <<<"$CARGO_ENCODED_RUSTFLAGS"
elif [[ -n ${RUSTFLAGS:-} ]]; then
    read -ra flags <<<"$RUSTFLAGS"
fi
flags+=("${remaps[@]}")
CARGO_ENCODED_RUSTFLAGS=$(IFS=$'\x1f' && echo "${flags[*]}")
export CARGO_ENCODED_RUSTFLAGS

# Where the Tauri build puts its output: it runs cargo in src-tauri, so ask cargo from there
# (a relative CARGO_TARGET_DIR resolves against that folder).
target=$(cd src-tauri && cargo metadata --format-version 1 --no-deps |
    node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>console.log(JSON.parse(s).target_directory))')
release=$target/release

# The bundler (linuxdeploy) extracts itself under $TMPDIR and leaves that behind: give it a
# private temporary folder and remove it afterwards, touching nothing else in /tmp.
bundle_tmp=$(mktemp -d)
check= # the folder for the leak check below, once it exists
trap 'rm -rf -- "$bundle_tmp" ${check:+"$check"}' EXIT

npx tauri build --no-bundle
mkdir -p "$out"
# The bare binary before bundling: `tauri bundle` patches the bundle type into it in place.
cp "$release/input-tester" "$out/input-tester-linux-x64"
TMPDIR=$bundle_tmp npx tauri bundle --bundles appimage,deb
cp "$release/bundle/appimage/Input Tester_${version}_amd64.AppImage" \
    "$out/input-tester-linux-x64.AppImage"
cp "$release/bundle/deb/Input Tester_${version}_amd64.deb" "$out/input-tester_${version}_amd64.deb"
chmod +x "$out/input-tester-linux-x64" "$out/input-tester-linux-x64.AppImage"

# No local paths in any shipped binary.
check=$(mktemp -d "$out/.check.XXXXXX")
(cd "$check" && "$out/input-tester-linux-x64.AppImage" --appimage-extract usr/bin/input-tester >/dev/null)
mkdir "$check/deb"
(cd "$check/deb" && ar x "$out/input-tester_${version}_amd64.deb" && tar xf data.tar.* usr/bin/input-tester)
repo_real=$(realpath "$repo")
leak_patterns=(-e "$HOME" -e "$home_real" -e "$CARGO_HOME" -e "$repo" -e "$repo_real"
    -e /run/media/ -e /var/home/)
leaks=0
for bin in "$out/input-tester-linux-x64" "$check/squashfs-root/usr/bin/input-tester" \
    "$check/deb/usr/bin/input-tester"; do
    n=$(strings "$bin" | grep -cF "${leak_patterns[@]}" || true)
    echo "local paths in ${bin#"$out/"}: $n"
    leaks=$((leaks + n))
done
if ((leaks > 0)); then
    echo "error: the binaries contain $leaks local build paths" >&2
    exit 1
fi

assets=(input-tester-linux-x64 input-tester-linux-x64.AppImage "input-tester_${version}_amd64.deb")
(cd "$out" && sha256sum "${assets[@]}" > SHA256SUMS)
echo "built $version into $out (SHA256SUMS written)"
