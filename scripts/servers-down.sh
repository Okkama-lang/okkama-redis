#!/usr/bin/env bash
# Stops and removes the test containers with their anonymous volumes (the
# Redis image declares VOLUME /data).
set -euo pipefail
. "$(dirname "$0")/test-env.sh"
for target in $OKKAMA_REDIS_TEST_TARGETS; do
    IFS=: read -r name _ _ <<<"$target"
    docker rm -f -v "$OKKAMA_REDIS_TEST_CONTAINER_PREFIX-$name" >/dev/null 2>&1 && echo "removed $OKKAMA_REDIS_TEST_CONTAINER_PREFIX-$name" || true
done
