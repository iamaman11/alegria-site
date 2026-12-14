#!/usr/bin/env bash
# Local, disposable service tests only. No CI identity, production credentials or deployment.
set -euo pipefail

cd "$(dirname "$0")/../app/rust"
export SQLX_OFFLINE=true
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
export CARGO_PROFILE_TEST_DEBUG="${CARGO_PROFILE_TEST_DEBUG:-0}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}"
# Use a dedicated output directory by default. This build enables historical
# workflows on the orchestrator and must not replace a production binary.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/local-integration}"
mkdir -p "$CARGO_TARGET_DIR"
target=$(cd "$CARGO_TARGET_DIR" && pwd)

stage=docker
trap 'echo "Local integration failed at $stage after ${SECONDS}s" >&2' ERR
printf 'Local checkout %s\n' "$(git rev-parse HEAD)"
git diff --quiet HEAD -- ../.. || echo "Tracked changes present. Results apply to the working tree."
docker info --format 'Docker {{.ServerVersion}}'

# Compile the same three binaries as the legacy replay job in one Cargo pass.
stage=workers
cargo build --locked -p temporal_worker -p outbox_worker -p temporal_orchestrator \
    --bin temporal_worker --bin outbox_worker --bin temporal_orchestrator \
    --features temporal_orchestrator/legacy-qdrant-v1,temporal_orchestrator/legacy-workflows
export INTEGRATION_OUTBOX_WORKER_BIN="$target/debug/outbox_worker"
export INTEGRATION_TEMPORAL_WORKER_BIN="$target/debug/temporal_worker"
export INTEGRATION_PURE_DAG_ORCHESTRATOR_BIN="$target/debug/temporal_orchestrator"

for stage in integration_harness integration_graph_e2e integration_qdrant_e2e integration_outbox_e2e integration_temporal_e2e; do
    filter=()
    if [[ "$stage" == integration_harness ]]; then
        filter=(_harness_)
    fi
    echo "Running $stage"
    cargo test --locked -p "$stage" --features e2e --lib -- "${filter[@]}" --test-threads=1
done
echo "Local integration passed in ${SECONDS}s"
