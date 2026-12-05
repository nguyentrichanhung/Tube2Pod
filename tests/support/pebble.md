# Local TLS-ALPN-01 integration test

Run from the repository root on a Linux Docker host. The container uses host
networking so Pebble can validate the Rust listener on loopback. The script
allocates ephemeral ports; if another process claims one before startup, rerun
it. The test trusts a temporary certificate for the ACME API and Pebble's
separate issuing root for the podcast HTTPS connection. It never calls a public
CA. It validates the IP identifier `127.0.0.1` using the `shortlived` profile
and checks the IP SAN, initial validation, a cached restart with
no order, and reissuance with reused authorization while the original
validation port is closed. Each run also fetches an enabled, seeded RSS feed
and checks that admin and mobile routes return 404 on the same HTTPS listener.

```bash
set -euo pipefail
scratch=$(mktemp -d)
prefix="t2p-pebble-${scratch##*.}"
trap 'docker rm -f "$prefix-ca" >/dev/null 2>&1 || true; rm -rf "$scratch"' EXIT

read -r api_port management_port PEBBLE_TLS_PORT < <(python3 - <<'PY'
import socket
ports = [socket.socket() for _ in range(3)]
for sock in ports:
    sock.bind(("127.0.0.1", 0))
print(*(sock.getsockname()[1] for sock in ports))
PY
)

openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost \
  -addext subjectAltName=IP:127.0.0.1 -addext basicConstraints=critical,CA:FALSE \
  -keyout "$scratch/api.key" -out "$scratch/api.pem" 2>/dev/null
chmod 644 "$scratch/api.key" # Only in this temporary, private test directory.
cat > "$scratch/pebble.json" <<JSON
{"pebble": {
  "listenAddress": "127.0.0.1:$api_port",
  "managementListenAddress": "127.0.0.1:$management_port",
  "certificate": "/fixture/api.pem", "privateKey": "/fixture/api.key",
  "httpPort": 0, "tlsPort": $PEBBLE_TLS_PORT,
  "profiles": {"shortlived": {"description": "160-hour IP certificates", "validityPeriod": 576000}}
}}
JSON

docker run -d --name "$prefix-ca" --network host -e PEBBLE_VA_NOSLEEP=1 -e PEBBLE_WFE_NONCEREJECT=0 -e PEBBLE_AUTHZREUSE=100 \
  -v "$scratch:/fixture:ro" ghcr.io/letsencrypt/pebble:latest \
  -config /fixture/pebble.json

export PEBBLE_API_CA="$scratch/api.pem" PEBBLE_ISSUED_CA="$scratch/root.pem"
export PEBBLE_DIRECTORY="https://127.0.0.1:$api_port/dir" PEBBLE_TLS_PORT
export PEBBLE_IP=127.0.0.1
curl --noproxy '*' --cacert "$PEBBLE_API_CA" --retry 10 --retry-connrefused \
  --retry-delay 1 -fsS "https://127.0.0.1:$management_port/roots/0" > "$PEBBLE_ISSUED_CA"

cargo test --locked --bin tube2pod -- sharing::tls --ignored
logs=$(docker logs "$prefix-ca" 2>&1)
orders=$(grep -c 'Added order .* to the db' <<< "$logs" || true)
test "$orders" -eq 2 || { echo "Expected two ACME orders, got $orders" >&2; exit 1; }
validations=$(grep -c 'set VALID by completed challenge' <<< "$logs" || true)
test "$validations" -eq 1 || { echo "Expected one completed challenge, got $validations" >&2; exit 1; }
echo "Pebble created two orders and completed one challenge across three runs."
```
