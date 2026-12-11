#!/usr/bin/env bash
# Generates throwaway test certificates into $OKKAMA_REDIS_TEST_CERTS:
#   ca.pem / ca.key          test CA
#   server.pem / server.key  server certificate for DNS:localhost only (no IP
#                            SAN, so connecting to 127.0.0.1 must fail the
#                            host name check)
#   client.pem / client.key  client certificate for mutual TLS
#   other-ca.pem             an unrelated CA that must not verify the server
set -euo pipefail
. "$(dirname "$0")/test-env.sh"
dir="$OKKAMA_REDIS_TEST_CERTS"
mkdir -p "$dir"
cd "$dir"
if [[ -f server.pem && -f client.pem && -f other-ca.pem ]]; then
    echo "test certificates already in $dir"
    exit 0
fi
days=30
openssl req -x509 -newkey rsa:2048 -nodes -days $days -subj "/CN=okkama-redis test CA" \
    -keyout ca.key -out ca.pem 2>/dev/null
openssl req -x509 -newkey rsa:2048 -nodes -days $days -subj "/CN=unrelated test CA" \
    -keyout other-ca.key -out other-ca.pem 2>/dev/null
openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" -keyout server.key -out server.csr 2>/dev/null
printf 'subjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\n' > server.ext
openssl x509 -req -in server.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days $days \
    -extfile server.ext -out server.pem 2>/dev/null
openssl req -newkey rsa:2048 -nodes -subj "/CN=okkama-redis test client" -keyout client.key -out client.csr 2>/dev/null
printf 'extendedKeyUsage=clientAuth\n' > client.ext
openssl x509 -req -in client.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days $days \
    -extfile client.ext -out client.pem 2>/dev/null
rm -f ./*.csr ./*.ext ./*.srl other-ca.key
# The server process in the container runs as a non-root user.
chmod 644 ./*.pem ./*.key
echo "test certificates written to $dir"
