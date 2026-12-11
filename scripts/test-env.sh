# Test-only settings shared by the scripts and the test suites. Source it:
#     . scripts/test-env.sh
# Every value can be overridden from the environment. The passwords are
# throwaway values for local containers; never put real credentials here.
: "${OKKAMA_REDIS_TEST_DIR:=$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")/.." && pwd)/.test}"
: "${OKKAMA_REDIS_TEST_HOST:=localhost}"
: "${OKKAMA_REDIS_TEST_PASSWORD:=test-only-default-pw}"
: "${OKKAMA_REDIS_TEST_APP_PASSWORD:=test-only-app-pw}"
# Pinned by the digest of the multi-platform index (linux/amd64 and linux/arm64
# run natively from the same reference).
: "${OKKAMA_REDIS_TEST_REDIS_IMAGE:=redis:7.4.2-alpine@sha256:02419de7eddf55aa5bcf49efb74e88fa8d931b4d77c07eff8a6b2144472b6952}"
: "${OKKAMA_REDIS_TEST_VALKEY_IMAGE:=valkey/valkey:8.1.12-alpine@sha256:9971099af41c36e887aabdfe22b80c0fe45df949163dfc9cb434febc57cfc3fc}"
# Containers are named PREFIX-redis and PREFIX-valkey.
: "${OKKAMA_REDIS_TEST_CONTAINER_PREFIX:=okkama-redis-test}"
# name:plain-port:tls-port for each server under test
: "${OKKAMA_REDIS_TEST_TARGETS:=redis:16379:16380 valkey:16479:16480}"
: "${OKKAMA_REDIS_TEST_CERTS:=$OKKAMA_REDIS_TEST_DIR/certs}"
export OKKAMA_REDIS_TEST_DIR OKKAMA_REDIS_TEST_HOST OKKAMA_REDIS_TEST_PASSWORD \
    OKKAMA_REDIS_TEST_APP_PASSWORD OKKAMA_REDIS_TEST_REDIS_IMAGE OKKAMA_REDIS_TEST_VALKEY_IMAGE \
    OKKAMA_REDIS_TEST_CONTAINER_PREFIX \
    OKKAMA_REDIS_TEST_TARGETS OKKAMA_REDIS_TEST_CERTS
