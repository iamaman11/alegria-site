#!/usr/bin/env bash
# Explicit public HTTPS acceptance on a fresh Linux runner. No production DSNs.
set -euo pipefail
umask 077
here=$(cd "$(dirname "$0")" && pwd)
root=$(git -C "$here" rev-parse --show-toplevel)
bin="$root/app/rust/target/release"
work=$(mktemp -d "$HOME/accept.XXXXXXXX")
export WORKER_BUILD_ID=$(git -C "$root" rev-parse HEAD)
export TEMPORAL_NAMESPACE="web-$(openssl rand -hex 6)"
project="stage25-$TEMPORAL_NAMESPACE"
compose=(docker compose --project-name "$project" -f "$work/compose.yml")
pids=()
cleanup() {
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
  "${compose[@]}" down -v >/dev/null 2>&1 || true
  if [[ -n ${catalog:-} ]]; then sudo unlink "$catalog" || true; fi
  find "$work" -type f -delete
}
trap cleanup EXIT
cp "$root"/infra/temporal/{setup_schema.sh,dynamicconfig.yaml} "$work/"
chmod 644 "$work"/{setup_schema.sh,dynamicconfig.yaml}
sed -e '/^  db:$/a\    ports: ["127.0.0.1::5432"]' -e '/^  temporal:$/a\    ports: ["127.0.0.1::7233"]' \
    -e '/^networks:/,$d' "$here/../b3/compose.yml" > "$work/compose.yml"
"${compose[@]}" up -d --wait
export TEMPORAL_URL="http://$("${compose[@]}" port temporal 7233)"
dbhost=$("${compose[@]}" port db 5432)
docker run --rm --network "${project}_default" temporalio/admin-tools:1.32.2 temporal operator namespace create \
  --namespace "$TEMPORAL_NAMESPACE" --address temporal:7233
pass=$(openssl rand -hex 24)
db() { "${compose[@]}" exec -T db psql -Xq -v ON_ERROR_STOP=1 -U b3admin -d b3app "$@"; }
baseline=$(sed -n 's/^-- ALEGRIA_SCHEMA_BASELINE_MIGRATION: //p' "$root/app/db/schema.sql")
test -n "$baseline"
db < "$root/app/db/schema.sql"
for migration in "$root"/app/db/migrations/*.sql; do
  if [[ ${migration##*/} > $baseline ]]; then db < "$migration"; fi
done
db -v pass="$pass" < "$here/web-fixture.sql"
"$bin/temporal_web_fetch" --export-trusted-catalog-v3 > "$work/web.json"
for owner in raw-source-registration site-knowledge-reads knowledge-schema; do
  "$bin/temporal_pg_effects" "--export-$owner-catalog" > "$work/$owner.json"
done
jq -cs '.[0] as $base | $base + {entries:map(.entries[]) }' "$work"/*.json > "$work/catalog"
test "$(wc -c < "$work/catalog")" -le 8388608
sudo install -d -o root -g root -m 755 /etc/alegria
catalog=$(sudo mktemp /etc/alegria/web-test.XXXXXXXX)
sudo install -m 644 "$work/catalog" "$catalog"
export TEMPORAL_OPERATION_DAG_CATALOG_PATH="$catalog"
dsn() { printf 'postgres://%s:%s@%s/b3app?sslmode=disable' "$1" "$pass" "$dbhost"; }
for role in schema_reader schema_writer auditreader raw_owner b3policy; do dsn "$role" > "$work/$role"; done
mkdir -m 700 "$work/archive"
start() { "$@" & pids+=("$!"); }
start env ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION=true "$bin/temporal_orchestrator"
start env ALEGRIA_ENABLE_WEB_OWNER_V1=true WEB_OWNER_ARCHIVE_ROOT="$work/archive" \
  WEB_OWNER_DATABASE_URL="$(dsn b3web)" "$bin/temporal_web_fetch"
start env ALEGRIA_ENABLE_PG_EFFECT_V3=true ALEGRIA_ENABLE_PG_OWNER_V1=true \
  PG_EFFECT_WORKER_DATABASE_URL="$(dsn b3pg)" PG_SCOPED_OBSERVATION_READER_DATABASE_URL_FILE="$work/auditreader" \
  PG_KNOWLEDGE_WRITER_DATABASE_URL_FILE="$work/schema_writer" PG_KNOWLEDGE_READER_DATABASE_URL_FILE="$work/schema_reader" \
  PG_RAW_SOURCE_DATABASE_URL_FILE="$work/raw_owner" PG_RAW_SOURCE_ARCHIVE_ROOT="$work/archive" "$bin/temporal_pg_effects"
openssl rand -hex 32 > "$work/key"
issuer=https://stage-25-auth.example.test
resource=https://stage-25.example.test/mcp
subject=32085907-1ada-4de0-89da-642cb58cbcba
start env ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE=true SITE_ARCHITECT_DIRECT_PURE_TENANT_ID=mcp-fixture \
  ALEGRIA_ENABLE_SITE_ARCHITECT_NATIVE_MCP=true SITE_ARCHITECT_NATIVE_MCP_SIGNING_KEY_FILE="$work/key" \
  SITE_ARCHITECT_NATIVE_MCP_ISSUER="$issuer" SITE_ARCHITECT_NATIVE_MCP_RESOURCE="$resource" \
  SITE_ARCHITECT_NATIVE_MCP_SUBJECT="$subject" SITE_ARCHITECT_NATIVE_MCP_BIND=127.0.0.1:38788 \
  SITE_ARCHITECT_NATIVE_POLICY_DATABASE_URL_FILE="$work/b3policy" SITE_ARCHITECT_NATIVE_POLICY_CONTEXT='workspace|accept' \
  "$bin/temporal_orchestrator_native_policy" --serve-native-mcp
for attempt in {1..30}; do nc -z 127.0.0.1 38788 && break; sleep 1; done
for pid in "${pids[@]}"; do kill -0 "$pid"; done
jq -n --arg sha "$WORKER_BUILD_ID" --arg issuer "$issuer" --arg resource "$resource" \
  --arg subject "$subject" --arg keyFile "$work/key" '
  def fetch($url): {source_url:$url,allowed_hosts:[($url|split("/")[2])],max_response_bytes:65536,max_redirects:1,timeout_seconds:15};
  def crawl($url): {seed:fetch($url),max_pages:1,max_depth:1,max_total_bytes:131072,max_total_seconds:30};
  {source_sha:$sha,run_name:"web-check",tenant_id:"mcp-fixture",cases:["A","B"],
   native:{address:"http://127.0.0.1:38788/v1/site-architect/command",$issuer,$resource,$subject,$keyFile},
   site:{site_key:"shop",topic_key:"delivery"},similar_site:{site_key:"twin",topic_key:"delivery"},site_title_filter:"Catalog",
   crawl:{first:crawl("https://www.iana.org/domains/reserved"),other:crawl("https://example.org/")},
   sources:{page:{input:fetch("https://example.org/"),expected_quote:"Example Domain"},
     pdf:{input:fetch("https://www.w3.org/WAI/ER/tests/xhtml/testfiles/resources/pdf/dummy.pdf"),expected_quote:"Dummy PDF file"}},
   authored_source:{edition:null,request:{kind:"text",material:{origin:"author_statement",origin_reference:"Fixture",
     observed_at_utc_seconds:(now|floor),permission:"internal_research",text:"Delivery within three days."}}}}' > "$work/run.json"
cd "$here/../.."
node --experimental-strip-types test/acceptance/web-setup.mjs "$work/run.json"
db <<'SQL'
INSERT INTO pipeline.web_owner_policies_v1(role_name,tenant_id,context_key,operation_id,allowed_hosts,
  max_response_bytes,max_redirects,timeout_seconds,max_pages,max_depth,max_total_bytes,max_total_seconds,expires_at)
SELECT 'b3web','mcp-fixture',ctx,op,ARRAY['example.org','www.iana.org','www.w3.org'],65536,1,15,1,
       CASE WHEN op='web.site.crawl' THEN 1 ELSE 0 END,131072,30,now()+interval '10 minutes'
FROM unnest(ARRAY['workspace|accept']) ctx
CROSS JOIN unnest(ARRAY['web.public_page.fetch','web.site.crawl']) op;
SQL
status=0
node --experimental-strip-types test/acceptance/run.mjs "$work/run.json" > "$work/results.json" || status=$?
jq '.cases' "$work/results.json"
jq -e '.cases.A.attempts==2 and .cases.A.remaining_before>0 and
  (.cases.B.citations | keys)==["authored","page","pdf"]' "$work/results.json" > /dev/null
db < "$here/web-receipts.sql"
test "$status" -eq 0
echo SIGNED_WEB_RECEIPTS=PASS
