#!/usr/bin/env bash
# Starts one Redis and one Valkey container for the tests, each with a plain
# and a TLS port, a password for the default user and a restricted ACL user
# `app` (keys app:* only, no FLUSHALL/FLUSHDB). Idempotent.
set -euo pipefail
. "$(dirname "$0")/test-env.sh"
"$(dirname "$0")/test-certs.sh" >/dev/null
for target in $OKKAMA_REDIS_TEST_TARGETS; do
    IFS=: read -r name plain tls <<<"$target"
    case "$name" in
        redis) image="$OKKAMA_REDIS_TEST_REDIS_IMAGE"; server=redis-server; cli=redis-cli ;;
        valkey) image="$OKKAMA_REDIS_TEST_VALKEY_IMAGE"; server=valkey-server; cli=valkey-cli ;;
        *) echo "unknown target $name" >&2; exit 2 ;;
    esac
    container="$OKKAMA_REDIS_TEST_CONTAINER_PREFIX-$name"
    if [[ "$(docker inspect -f '{{.State.Running}}' "$container" 2>/dev/null || true)" == true ]]; then
        echo "$container already running"
        continue
    fi
    docker rm -f -v "$container" >/dev/null 2>&1 || true
    docker run -d --name "$container" \
        -p "127.0.0.1:$plain:6379" -p "127.0.0.1:$tls:6380" \
        -v "$OKKAMA_REDIS_TEST_CERTS:/certs:ro" \
        --memory 256m --cpus 1 \
        "$image" "$server" \
        --port 6379 --tls-port 6380 \
        --tls-cert-file /certs/server.pem --tls-key-file /certs/server.key \
        --tls-ca-cert-file /certs/ca.pem --tls-auth-clients optional \
        --requirepass "$OKKAMA_REDIS_TEST_PASSWORD" \
        --user app on ">$OKKAMA_REDIS_TEST_APP_PASSWORD" "~app:*" "&*" +@all -flushall -flushdb -keys \
        --save "" --appendonly no >/dev/null
    for _ in $(seq 1 50); do
        if docker exec "$container" "$cli" -a "$OKKAMA_REDIS_TEST_PASSWORD" --no-auth-warning ping 2>/dev/null | grep -q PONG; then
            break
        fi
        sleep 0.2
    done
    docker exec "$container" "$cli" -a "$OKKAMA_REDIS_TEST_PASSWORD" --no-auth-warning ping | grep -q PONG
    echo "$container: $image on 127.0.0.1:$plain (plain) and :$tls (TLS)"
done
