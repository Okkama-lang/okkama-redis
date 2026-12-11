#!/usr/bin/env bash
# Builds a clean Blade project that depends on a copy of this repository (as
# pkg/redis), runs the README quickstart through `blade run`, then runs every
# tests/*.ok suite with `okkama run -t` against each server in
# OKKAMA_REDIS_TEST_TARGETS, over RESP2 and RESP3.
#
# Needs `okkama` and `blade` (0.7.2 or later) on PATH, the servers from
# scripts/servers-up.sh, and the Okkama Rust SDK (okkama-ext 0.1.0) from
# crates.io. Until it is published, set OKKAMA_EXT_SOURCE to a directory
# source made by scripts/sdk-candidate-source.sh from the SDK's packaged
# .crate files (Okkama #1238); the generated project's .cargo/config.toml
# routes crates.io to it. Nothing in this repository refers to it.
#
#     . scripts/test-env.sh && scripts/servers-up.sh
#     OKKAMA_EXT_SOURCE=/path/to/sdk-source scripts/okkama-tests.sh [suite...]
#
# OKKAMA_REDIS_CHECK_ONLY=1 stops after `blade sync` and type-checks the
# quickstart and the suites against the installed package (no Cargo, no SDK,
# no servers).
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
. "$here/scripts/test-env.sh"
work="$OKKAMA_REDIS_TEST_DIR/blade"
rm -rf "$work"
mkdir -p "$work/redis" "$work/app/src" "$work/app/tests"

# The package exactly as git would ship it (tracked plus new, unignored files).
(cd "$here" && git ls-files -co --exclude-standard | grep -v '^\.test/' | rsync -a --files-from=- ./ "$work/redis/")

cd "$work/app"
cat > blade.toml <<TOML
[module]
name = "suite"
version = "1.0.0"

[build]
entry = "src/main.ok"
output = "target/suite.spb"

[dependencies]
redis = { path = "../redis", version = "0.1.0" }

[native]
allow = ["redis"]
TOML
if [[ -n "${OKKAMA_EXT_SOURCE:-}" ]]; then
    mkdir -p .cargo
    printf '[source.crates-io]\nreplace-with = "okkama-sdk-candidate"\n\n[source.okkama-sdk-candidate]\ndirectory = "%s"\n' \
        "$(cd "$OKKAMA_EXT_SOURCE" && pwd)" > .cargo/config.toml
fi
cp "$here/examples/quickstart.ok" src/main.ok
cp "$here"/tests/*.ok tests/

blade sync
if [[ "${OKKAMA_REDIS_CHECK_ONLY:-}" == 1 ]]; then
    # Compile-time checks only: no Cargo, no servers.
    for f in src/main.ok tests/*.ok; do
        echo "== okkama check $f"
        okkama check "$f"
    done
    exit 0
fi
if ! blade build; then
    echo "::error::blade build failed. If Cargo cannot find okkama-ext: the Okkama Rust SDK is not published yet; set OKKAMA_EXT_SOURCE (see README, Install)." >&2
    exit 1
fi
lib="$(ls "$PWD"/target/native/redis/extension.* | head -1)"

first="${OKKAMA_REDIS_TEST_TARGETS%% *}"
IFS=: read -r _ plain _ <<<"$first"
echo "== quickstart (blade run) against port $plain"
OKKAMA_REDIS_PORT="$plain" OKKAMA_REDIS_PASSWORD="$OKKAMA_REDIS_TEST_PASSWORD" blade run

suites=("$@")
if [[ ${#suites[@]} -eq 0 ]]; then
    suites=()
    for f in tests/*.ok; do
        [[ "$(basename "$f")" == server.ok ]] || suites+=("$(basename "$f" .ok)")
    done
fi
status=0
for target in $OKKAMA_REDIS_TEST_TARGETS; do
    IFS=: read -r name plain tls <<<"$target"
    for resp3 in false true; do
        for suite in "${suites[@]}"; do
            echo "== $suite on $name (resp3=$resp3)"
            if ! OKKAMA_REDIS_TEST_PORT="$plain" OKKAMA_REDIS_TEST_TLS_PORT="$tls" OKKAMA_REDIS_TEST_RESP3="$resp3" \
                OKKAMA_REDIS_TEST_SERVER="$name" OKKAMA_REDIS_TEST_RUN="$name-$resp3-$$" \
                okkama run -t --ext "$lib" "tests/$suite.ok"; then
                status=1
            fi
        done
    done
done
exit $status
