#!/usr/bin/env bash
# Stops and removes the test containers.
set -euo pipefail
. "$(dirname "$0")/test-env.sh"
for target in $OKKAMA_REDIS_TEST_TARGETS; do
    IFS=: read -r name _ _ <<<"$target"
    docker rm -f "okkama-redis-test-$name" >/dev/null 2>&1 && echo "removed okkama-redis-test-$name" || true
done
