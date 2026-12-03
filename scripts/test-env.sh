# Test-only settings shared by the scripts and the test suites. Source it:
#     . scripts/test-env.sh
# Every value can be overridden from the environment. The passwords are
# throwaway values for local containers; never put real credentials here.
: "${OKKAMA_REDIS_TEST_DIR:=$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")/.." && pwd)/.test}"
: "${OKKAMA_REDIS_TEST_HOST:=localhost}"
: "${OKKAMA_REDIS_TEST_PASSWORD:=test-only-default-pw}"
: "${OKKAMA_REDIS_TEST_APP_PASSWORD:=test-only-app-pw}"
: "${OKKAMA_REDIS_TEST_REDIS_IMAGE:=redis:7.4.2-alpine}"
: "${OKKAMA_REDIS_TEST_VALKEY_IMAGE:=valkey/valkey:8.1.12-alpine}"
# name:plain-port:tls-port for each server under test
: "${OKKAMA_REDIS_TEST_TARGETS:=redis:16379:16380 valkey:16479:16480}"
: "${OKKAMA_REDIS_TEST_CERTS:=$OKKAMA_REDIS_TEST_DIR/certs}"
export OKKAMA_REDIS_TEST_DIR OKKAMA_REDIS_TEST_HOST OKKAMA_REDIS_TEST_PASSWORD \
    OKKAMA_REDIS_TEST_APP_PASSWORD OKKAMA_REDIS_TEST_REDIS_IMAGE OKKAMA_REDIS_TEST_VALKEY_IMAGE \
    OKKAMA_REDIS_TEST_TARGETS OKKAMA_REDIS_TEST_CERTS
