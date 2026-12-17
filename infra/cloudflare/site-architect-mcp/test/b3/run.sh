#!/usr/bin/env bash
# Run with the assembled trusted catalog, stage-two-catalog.mjs report,
# matching Rust binary directory and a directory for the evidence.
set -euo pipefail
if [[ $# != 4 ]]; then
  echo "Usage: $0 trusted-owner-catalog.json report.json rust-bin-dir output-dir" >&2
  exit 2
fi
here=$(cd "$(dirname "$0")" && pwd)
root=$(git -C "$here" rev-parse --show-toplevel)
bin=$(realpath "$3")
sha=$(jq -er '.sha | select(test("^[0-9a-f]{40}$"))' "$2")
mkdir -p "$4"
work=$(mktemp -d "$(realpath "$4")/mcp-b3.XXXXXXXX")
suffix=$(basename "$work" | cut -d. -f2 | tr '[:upper:]' '[:lower:]')
project="alegria-b3-$suffix"
image="$project:base"
namespace="mcp-b3-$suffix"
compose=(docker compose --project-name "$project" --file "$work/compose.yml")
services=()
images=()
cleanup() {
  if (( ${#services[@]} )); then docker rm -f "${services[@]}" >/dev/null 2>&1 || true; fi
  "${compose[@]}" down --volumes > "$work/cleanup.log" 2>&1 || true
  for ((index=${#images[@]}-1; index>=0; index--)); do docker image rm "${images[index]}" >> "$work/cleanup.log" 2>&1 || true; done
}
trap cleanup EXIT

jq -e '
  select((.ownerCases | length) == 36 and (.compatibilityCases | length) == 1)
  | .ownerCases + .compatibilityCases
  | select(([.[].operation] | unique | length) == 37)
' "$2" > "$work/inputs.json"
cp "$here/compose.yml" "$work/"
cp "$root/infra/temporal/"{setup_schema.sh,dynamicconfig.yaml} "$work/"
chmod 0644 "$work/"{setup_schema.sh,dynamicconfig.yaml}
if ! "${compose[@]}" up -d --wait > "$work/compose.log" 2>&1; then
  "${compose[@]}" logs db temporal-schema temporal >> "$work/compose.log" 2>&1 || true
  printf 'B3 startup failed. See %s/compose.log\n' "$work" >&2
  exit 1
fi

db() {
  "${compose[@]}" exec -T db psql -X -v ON_ERROR_STOP=1 -U b3admin -d b3app "$@"
}
{
  db < "$root/app/db/schema.sql"
  baseline=$(sed -n 's/^-- ALEGRIA_SCHEMA_BASELINE_MIGRATION: //p' "$root/app/db/schema.sql")
  [[ -n "$baseline" ]]
  for migration in "$root"/app/db/migrations/*.sql; do
    if [[ ${migration##*/} > $baseline ]]; then db < "$migration"; fi
  done
  db < "$here/policy.sql"
} > "$work/postgres.log" 2>&1

docker run --rm --network "${project}_default" -e NO_PROXY='*' -e HTTPS_PROXY= -e HTTP_PROXY= \
  temporalio/admin-tools:1.32.2 temporal operator namespace create --namespace "$namespace" --address temporal:7233

# Reuse the host's runtime libraries for its independently compiled binaries.
# The scratch image has no package installation step or external network.
context="$work/image"
mkdir -p "$context/"{bin,etc/alegria,archive,libs}
chmod 0755 "$context/etc" "$context/etc/alegria"
touch "$context/archive/.fixture"
cp "$1" "$context/etc/alegria/catalog.json"
for worker in temporal_acquisition_pure temporal_truth_pure temporal_semantic_pure temporal_pg_effects temporal_web_fetch; do
  cp "$bin/$worker" "$context/bin/"
done
cp "$bin/examples/validate_owner_fixtures" "$context/bin/"
cp -L /lib64/ld-linux-x86-64.so.2 "$context/"
for binary in "$context"/bin/*; do
  ldd "$binary" | awk '$2 == "=>" && $3 ~ /^\// {print $3}'
done | sort -u | while read -r lib; do cp -L "$lib" "$context/libs/"; done
cat > "$context/Dockerfile" <<'DOCKERFILE'
FROM scratch
COPY --chmod=0555 ld-linux-x86-64.so.2 /lib64/ld-linux-x86-64.so.2
COPY --chmod=0555 libs/ /lib/x86_64-linux-gnu/
COPY --chmod=0755 etc/ /etc/
COPY --chmod=0444 etc/alegria/catalog.json /etc/alegria/catalog.json
COPY --chown=10001:10001 --chmod=0700 archive /fixture/archive
ENV TEMPORAL_OPERATION_DAG_CATALOG_PATH=/etc/alegria/catalog.json TEMPORAL_URL=http://temporal:7233 \
    HTTP_PROXY= HTTPS_PROXY= ALL_PROXY= http_proxy= https_proxy= all_proxy= NO_PROXY=* no_proxy=*
DOCKERFILE
# Keep each image small even on Docker storage drivers that copy all its layers.
printf 'bin/\nworkers/\n' > "$context/.dockerignore"
docker build --network=none --tag "$image" "$context" > "$work/image.log" 2>&1
images+=("$image")
for binary in "$context"/bin/*; do
  worker=${binary##*/}
  worker_context="$context/workers/$worker"
  mkdir -p "$worker_context"
  mv "$binary" "$worker_context/worker"
  cat > "$worker_context/Dockerfile" <<DOCKERFILE
FROM $image
COPY --chmod=0555 worker /usr/bin/$worker
DOCKERFILE
  docker build --network=none --tag "$project:$worker" "$worker_context" >> "$work/image.log" 2>&1
  images+=("$project:$worker")
  rm "$worker_context/worker"
done
common=(--network "${project}_default" --read-only --cap-drop ALL --security-opt no-new-privileges
  --user 10001:10001 -e "TEMPORAL_NAMESPACE=$namespace" -e "WORKER_BUILD_ID=$sha")
start() {
  local name="$project-$1" worker=$2
  shift 2
  docker run -d --name "$name" "${common[@]}" "$@" --entrypoint "/usr/bin/$worker" "$project:$worker"
  services+=("$name")
}
start acquisition temporal_acquisition_pure -e ALEGRIA_ENABLE_ACQUISITION_PURE_OWNER_V1=true
start truth temporal_truth_pure -e ALEGRIA_ENABLE_TRUTH_PURE_OWNER_V1=true
start semantic temporal_semantic_pure -e ALEGRIA_ENABLE_SEMANTIC_PURE_OWNER_V1=true
start pg temporal_pg_effects -e ALEGRIA_ENABLE_PG_EFFECT_V3=true -e ALEGRIA_ENABLE_PG_OWNER_V1=true \
  -e 'PG_EFFECT_WORKER_DATABASE_URL=postgres://b3pg:b3-pg-fixture@db:5432/b3app?sslmode=disable'
start web temporal_web_fetch -e ALEGRIA_ENABLE_WEB_OWNER_V1=true -e WEB_OWNER_ARCHIVE_ROOT=/fixture/archive \
  -e 'WEB_OWNER_DATABASE_URL=postgres://b3web:b3-web-fixture@db:5432/b3app?sslmode=disable'

status=0
docker run --rm -i "${common[@]}" --entrypoint /usr/bin/validate_owner_fixtures "$project:validate_owner_fixtures" \
  < "$work/inputs.json" > "$work/validate-only.jsonl" 2> "$work/validate-only.log" || status=$?
for name in "${services[@]}"; do docker logs "$name" > "$work/$name.log" 2>&1; done
db -At -c "SELECT json_build_object(
    'business_runs',(SELECT count(*) FROM pipeline.operation_dag_business_runs_v1),
    'web_attempts',(SELECT count(*) FROM pipeline.web_owner_attempts_v1),
    'web_receipts',(SELECT count(*) FROM pipeline.web_owner_receipts_v1),
    'fixture_policies',(SELECT count(*) FROM pipeline.site_architect_execution_policies_v1 WHERE principal_id='mcp-b3-fixture'),
    'enabled_fixture_policies',(SELECT count(*) FROM pipeline.site_architect_execution_policies_v1 WHERE enabled)
  );" > "$work/database.json"
printf 'B3 evidence in %s\n' "$work"
(( status == 0 ))
jq -es --slurpfile inputs "$work/inputs.json" '
  (map(.operation) | sort) == ($inputs[0] | map(.operation) | sort)
  and all(.[]; .status == "accepted" and .execution_children == 0 and .activities == 0)
' "$work/validate-only.jsonl" > /dev/null
jq -e '. == {business_runs:0,web_attempts:0,web_receipts:0,fixture_policies:1,enabled_fixture_policies:0}' "$work/database.json" > /dev/null
