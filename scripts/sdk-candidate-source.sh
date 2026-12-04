#!/usr/bin/env bash
# Builds a Cargo directory source that stands in for crates.io while the
# Okkama Rust SDK (okkama-ext, okkama-ext-abi, okkama-ext-macros; Okkama #1238)
# is not published: the candidate SDK's .crate files plus every crates.io
# package that native/Cargo.lock records, each checked against the lock.
#
#     scripts/sdk-candidate-source.sh CRATES_DIR OUT_DIR
#
# CRATES_DIR holds the SDK's packaged .crate files (`cargo package` output).
# OUT_DIR is created empty. The script prints the Cargo configuration that
# routes crates.io to it; put it in $CARGO_HOME/config.toml (a dedicated,
# empty CARGO_HOME is best), never in this repository. native/Cargo.toml
# keeps `okkama-ext = "0.1.0"` and native/Cargo.lock records the SDK as a
# crates.io package, so `blade build` (cargo build --locked) needs nothing
# else.
#
# With --refresh-lock, the SDK entries of native/Cargo.lock are rewritten to
# the given .crate files (their crates.io source and checksums), the other
# packages staying where they are; do it once per SDK candidate, and once more
# with the published crates.
set -euo pipefail
refresh=0
if [[ "${1:-}" == --refresh-lock ]]; then refresh=1; shift; fi
crates="$(cd "${1:?directory with the SDK .crate files}" && pwd)"
out="${2:?output directory (created)}"
here="$(cd "$(dirname "$0")/.." && pwd)"
lock="$here/native/Cargo.lock"
sdk="okkama-ext okkama-ext-abi okkama-ext-macros"

if [[ -e "$out" ]]; then echo "$out exists; give a new directory" >&2; exit 1; fi
mkdir -p "$out"
out="$(cd "$out" && pwd)"
if command -v sha256sum >/dev/null; then sha() { sha256sum "$1" | awk '{print $1}'; }
else sha() { shasum -a 256 "$1" | awk '{print $1}'; }; fi

# A directory source entry: the unpacked crate and .cargo-checksum.json with
# the .crate's sha256 (what Cargo.lock records) and each file's sha256.
unpack() {
    local file="$1" sum="$2" name="$3"
    tar -xzf "$file" -C "$out"
    [[ -d "$out/$name" ]] || { echo "$file does not unpack to $name/" >&2; exit 1; }
    python3 -I - "$out/$name" "$sum" <<'PY'
import hashlib, json, os, sys
root, package = sys.argv[1], sys.argv[2]
files = {}
for base, _, names in os.walk(root):
    for name in names:
        path = os.path.join(base, name)
        with open(path, "rb") as f:
            files[os.path.relpath(path, root)] = hashlib.sha256(f.read()).hexdigest()
with open(os.path.join(root, ".cargo-checksum.json"), "w") as f:
    json.dump({"files": files, "package": package}, f)
PY
}

# The SDK candidate.
for name in $sdk; do
    matches=("$crates/$name"-[0-9]*.crate)
    [[ -f "${matches[0]}" && ${#matches[@]} -eq 1 ]] || { echo "need exactly one $name-*.crate in $crates" >&2; exit 1; }
    file="${matches[0]}"
    unpack "$file" "$(sha "$file")" "$(basename "$file" .crate)"
    echo "SDK  $(basename "$file") $(sha "$file")" >&2
done

# Every other crates.io package of native/Cargo.lock, downloaded and checked.
python3 -I - "$lock" $sdk <<'PY' > "$out/.thirdparty"
import re, sys
lock, sdk = sys.argv[1], set(sys.argv[2:])
for block in open(lock, encoding="utf-8").read().split("[[package]]")[1:]:
    field = lambda key: (re.search(r'^%s = "([^"]*)"' % key, block, re.M) or [None, None])[1]
    name, version, source, checksum = field("name"), field("version"), field("source"), field("checksum")
    if name in sdk or source != "registry+https://github.com/rust-lang/crates.io-index":
        continue
    if not checksum:
        sys.exit("%s %s has no checksum in Cargo.lock" % (name, version))
    print(name, version, checksum)
PY
download="$out/.download"
mkdir -p "$download"
count=0
while read -r name version checksum; do
    file="$download/$name-$version.crate"
    curl -fsSL -o "$file" "https://static.crates.io/crates/$name/$name-$version.crate"
    actual="$(sha "$file")"
    if [[ "$actual" != "$checksum" ]]; then
        echo "checksum mismatch for $name $version: Cargo.lock $checksum, crates.io $actual" >&2
        exit 1
    fi
    unpack "$file" "$checksum" "$name-$version"
    count=$((count + 1))
done < "$out/.thirdparty"
rm -rf "$download" "$out/.thirdparty"
echo "crates.io packages from native/Cargo.lock: $count" >&2

config="[source.crates-io]
replace-with = \"okkama-sdk-candidate\"

[source.okkama-sdk-candidate]
directory = \"$out\""

if [[ $refresh == 1 ]]; then
    # Drop the SDK's entries and let Cargo record them again from the
    # directory source; everything else is resolved from the lock as is.
    python3 -I - "$lock" $sdk <<'PY'
import re, sys
lock, sdk = sys.argv[1], set(sys.argv[2:])
text = open(lock, encoding="utf-8").read()
head, *blocks = text.split("[[package]]")
keep = [b for b in blocks if re.search(r'^name = "([^"]*)"', b, re.M).group(1) not in sdk]
open(lock, "w", encoding="utf-8").write(head + "".join("[[package]]" + b for b in keep))
PY
    home="$(mktemp -d)"
    trap 'rm -rf "$home"' EXIT
    printf '%s\n' "$config" > "$home/config.toml"
    CARGO_HOME="$home" cargo metadata --offline --format-version 1 --manifest-path "$here/native/Cargo.toml" >/dev/null
    CARGO_HOME="$home" cargo tree --offline --locked --manifest-path "$here/native/Cargo.toml" -i okkama-ext >/dev/null
    echo "native/Cargo.lock: SDK entries refreshed" >&2
fi

echo "# Put this in \$CARGO_HOME/config.toml:" >&2
printf '%s\n' "$config"
