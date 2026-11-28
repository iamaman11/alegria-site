#!/usr/bin/env bash
# Isolated standalone Compose bind-secret readiness check; contains no real DSN.
set -euo pipefail
if [[ "$(uname -s)" != Linux ]] || [[ "$(id -u)" != 0 ]]; then
  echo 'Run on the Linux Docker host with privileges to chown a temporary file.' >&2
  exit 1
fi
root="$(cd "$(dirname "$0")/../.." && pwd)"
python3 "$root/infra/temporal/check_v3_evaluation_topology.py"
tmp="$(mktemp -d)"
project="pg-secret-check-$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')"
trap 'rm -rf -- "$tmp"' EXIT
printf '%s\n' 'dummy-readiness-value' > "$tmp/secret"
chown 65532:65532 "$tmp/secret"
chmod 400 "$tmp/secret"
export PG_READINESS_SECRET="$tmp/secret"
cat > "$tmp/compose.yml" <<'YAML'
services:
  probe:
    image: alpine:3.21
    user: "65532:65532"
    network_mode: none
    secrets:
      - pg_effect_worker_dsn
    entrypoint: ["/bin/sh", "-ec"]
    command:
      - |
        f=/run/secrets/pg_effect_worker_dsn
        test -f "$$f"
        test ! -L "$$f"
        test -r "$$f"
        mode="$$(stat -c %a "$$f")"
        case "$$mode" in 400|600) ;; *) exit 42 ;; esac
        test "$$(cat "$$f")" = dummy-readiness-value
secrets:
  pg_effect_worker_dsn:
    file: ${PG_READINESS_SECRET}
YAML
compose=(docker compose -p "$project" -f "$tmp/compose.yml")
"${compose[@]}" run --rm --no-deps probe
chmod 644 "$tmp/secret"
status=0
"${compose[@]}" run --rm --no-deps probe || status=$?
if [[ "$status" != 42 ]]; then
  echo "FAIL: expected the probe to reject insecure permissions (exit 42), got $status" >&2
  exit 1
fi
echo 'PASS: standalone Compose secret is readable by UID 65532 and insecure mode is rejected'
