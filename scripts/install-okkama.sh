#!/usr/bin/env bash
# Installs a released Okkama toolchain (okkama, blade, sparrow) into PREFIX
# after checking the archive against the release's .sha256 file.
#     scripts/install-okkama.sh 0.7.2 linux-x86_64 "$HOME/okkama-0.7.2"
set -euo pipefail
version="${1:?version, e.g. 0.7.2}"
platform="${2:?platform: linux-x86_64 or macos-aarch64}"
prefix="${3:?install prefix}"
name="okkama-$version-$platform.tar.gz"
base="https://github.com/Okkama-lang/okkama/releases/download/v$version"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
curl -fsSL -o "$work/$name" "$base/$name"
curl -fsSL -o "$work/$name.sha256" "$base/$name.sha256"
expected="$(awk '{print $1}' "$work/$name.sha256")"
if command -v sha256sum >/dev/null; then actual="$(sha256sum "$work/$name" | awk '{print $1}')"
else actual="$(shasum -a 256 "$work/$name" | awk '{print $1}')"; fi
if [[ "$expected" != "$actual" ]]; then
    echo "checksum mismatch for $name: expected $expected, got $actual" >&2
    exit 1
fi
mkdir -p "$work/x"
tar -xzf "$work/$name" -C "$work/x"
"$work/x/okkama-$version-$platform/install.sh" --prefix "$prefix"
"$prefix/bin/okkama" --version
