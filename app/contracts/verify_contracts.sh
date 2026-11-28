#!/usr/bin/env bash
# Generated bindings are build outputs. Compile the tracked source schemas.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
exec bash "$ROOT_DIR/automation/check_schema_compilation.sh"
