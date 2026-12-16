#!/usr/bin/env bash
# Execute Cargo in the same official image and absolute workspace as the
# independent native compiler jobs. The Ubuntu host only starts the container.
set -euo pipefail

if (( $# < 3 )); then
  echo 'usage: run_ci_rust_container.sh SOURCE_DIR DIAGNOSTICS_DIR COMMAND [ARG...]' >&2
  exit 2
fi
source_dir="$(realpath "$1")"
diagnostics_dir="$(realpath -m "$2")"
shift 2
root="$(cd "$(dirname "$0")/.." && pwd)"
version="$(python3 -c 'import sys,tomllib; print(tomllib.load(open(sys.argv[1],"rb"))["toolchain"]["channel"])' "$root/rust-toolchain.toml")"
test -n "$GITHUB_REPOSITORY"
repo_name="${GITHUB_REPOSITORY##*/}"
native_workspace="/__w/$repo_name/$repo_name"

# A write-capable token is never inferred from an event or manufactured by
# changing an environment variable. Only the trusted job's actual mode may
# authorize writes; GitHub enforces the corresponding token scope.
case "${SCCACHE_GHA_RW_MODE:-}" in
  READ_ONLY) ;;
  READ_WRITE)
    if [[ "$GITHUB_EVENT_NAME" != push || "$GITHUB_REF" != refs/heads/main ||
          "${ACTIONS_CACHE_MODE:-}" != write ]]; then
      echo 'CI_RUST_CACHE_AUTHORIZATION=FAIL' >&2
      exit 1
    fi
    ;;
  *) echo 'CI_RUST_CACHE_AUTHORIZATION=FAIL missing mode' >&2; exit 1 ;;
esac
test -n "$ACTIONS_RESULTS_URL"
test -n "$ACTIONS_RUNTIME_TOKEN"
test "${ACTIONS_CACHE_SERVICE_V2:-}" = on
test -x "$SCCACHE_PATH"
mkdir -p "$HOME/.cargo/registry" "$HOME/.cargo/git" "$diagnostics_dir"

docker run --rm \
  --env ACTIONS_RESULTS_URL --env ACTIONS_RUNTIME_TOKEN \
  --env ACTIONS_CACHE_SERVICE_V2 --env ACTIONS_CACHE_MODE \
  --env SCCACHE_GHA_ENABLED --env SCCACHE_GHA_RW_MODE --env SCCACHE_GHA_VERSION --env SCCACHE_LOG \
  --env GITHUB_SHA --env GITHUB_RUN_ID --env GITHUB_RUN_ATTEMPT \
  --env GITHUB_REF --env GITHUB_EVENT_NAME --env CI_SOURCE_SHA --env CI_PLAN_SHA \
  --env CARGO_BUILD_JOBS --env SQLX_OFFLINE \
  --env CI=true --env GITHUB_ACTIONS=true --env RUNNER_OS=Linux --env RUNNER_ARCH=X64 \
  --env RUSTC_WRAPPER=sccache --env PLAYWRIGHT_SKIP_DRIVER_DOWNLOAD=1 \
  --env SCCACHE_ERROR_LOG=/diagnostics/sccache.log \
  --env CARGO_HOME=/github/home/.cargo --env HOME=/github/home \
  --env GITHUB_WORKSPACE="$native_workspace" --env ALEGRIA_RUST_TOOLCHAIN="$version" \
  --volume "$source_dir:$native_workspace" \
  --volume "$diagnostics_dir:/diagnostics" \
  --volume "$root/automation/report_sccache_failures.py:/cache-reporter.py:ro" \
  --volume "$HOME/.cargo/registry:/github/home/.cargo/registry" \
  --volume "$HOME/.cargo/git:/github/home/.cargo/git" \
  --volume "$(readlink -f "$SCCACHE_PATH"):/usr/local/bin/sccache:ro" \
  --workdir "$native_workspace" "rust:$version-slim-trixie" \
  bash -euo pipefail -c '
    apt-get update
    apt-get install -y --no-install-recommends git python3 ca-certificates curl unzip zstd protobuf-compiler libprotobuf-dev libssl-dev pkg-config ripgrep
    rm -rf /var/lib/apt/lists/*
    . /etc/os-release
    test "$VERSION_CODENAME" = trixie
    test "$(rustc --version | cut -d " " -f 2)" = "$ALEGRIA_RUST_TOOLCHAIN"
    getconf GNU_LIBC_VERSION
    git config --global --add safe.directory "$GITHUB_WORKSPACE"
    finish() {
      local status=$?
      sccache --show-stats --stats-format=json > /diagnostics/stats.json || status=1
      exit "$status"
    }
    trap finish EXIT
    if [[ "$SCCACHE_GHA_RW_MODE" == READ_WRITE ]]; then
      python3 /cache-reporter.py --log /diagnostics/sccache.log --probe
    fi
    "$@"
  ' -- "$@"
