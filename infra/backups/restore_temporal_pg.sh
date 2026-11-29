#!/usr/bin/env bash
set -euo pipefail

[ $# -eq 1 ] || { echo "usage: $0 <dump.sql>" >&2; exit 1; }
FILE="$1"

[ "${ALEGRIA_ALLOW_DESTRUCTIVE_RESTORE:-}" = "YES" ] || {
  echo "[restore][BLOCKED] live-schema restore requires ALEGRIA_ALLOW_DESTRUCTIVE_RESTORE=YES" >&2
  exit 2
}
[ -s "$FILE" ] || { echo "[restore][BLOCKED] dump file missing or empty" >&2; exit 2; }

source "$(dirname "${BASH_SOURCE[0]}")/restore_common.sh"
restore_temporal_dump temporal "$FILE"
