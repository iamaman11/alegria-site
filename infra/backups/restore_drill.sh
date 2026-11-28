#!/usr/bin/env bash
# Recoverability drill: restore both real dumps into TEMPORARY databases only.
# Never drop a schema in the running Alegria/Temporal databases.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
source "$ROOT_DIR/infra/backups/restore_common.sh"
stamp="$(date -u +%Y%m%d%H%M%S)_$$_$RANDOM"
business_db="alegria_restore_drill_$stamp"
temporal_db="temporal_restore_drill_$stamp"
business_created=0
temporal_created=0
verified=0

cleanup() {
  status=$?
  trap - EXIT
  set +e
  if [ "$temporal_created" = 1 ]; then
    docker exec alegria_postgres_temporal dropdb -U temporal --if-exists --force "$temporal_db" >/dev/null
    if [ $? -ne 0 ]; then
      echo "[restore_drill][FAIL] could not clean temporary Temporal DB $temporal_db" >&2
      status=1
    fi
  fi
  if [ "$business_created" = 1 ]; then
    docker exec alegria_postgres dropdb -U postgres --if-exists --force "$business_db" >/dev/null
    if [ $? -ne 0 ]; then
      echo "[restore_drill][FAIL] could not clean temporary business DB $business_db" >&2
      status=1
    fi
  fi
  if [ "$status" -eq 0 ] && [ "$verified" -eq 1 ]; then
    echo "[restore_drill] PASS: both isolated restores validated and temporary databases removed"
  else
    echo "[restore_drill][FAIL] incomplete isolated restore or cleanup" >&2
    status=1
  fi
  exit "$status"
}
trap cleanup EXIT

business_dump="$("$ROOT_DIR/infra/backups/backup_business_pg.sh")"
temporal_dump="$("$ROOT_DIR/infra/backups/backup_temporal_pg.sh")"
[ -s "$business_dump" ] && [ -s "$temporal_dump" ] || {
  echo "[restore_drill][FAIL] empty backup dump" >&2; exit 1;
}

# Creating separate databases in EXISTING Postgres containers is non-destructive.
docker exec alegria_postgres createdb -U postgres -O postgres "$business_db"
business_created=1
docker exec alegria_postgres_temporal createdb -U temporal -O temporal "$temporal_db"
temporal_created=1
restore_business_dump "$business_db" "$business_dump" >/dev/null
restore_temporal_dump "$temporal_db" "$temporal_dump" >/dev/null

schema_sql="SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE c.relkind IN ('r','p') AND n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%';"
business_rows_sql="SELECT count(*) FROM pipeline.execution_runs UNION ALL SELECT count(*) FROM system.sync_outbox UNION ALL SELECT count(*) FROM site.cms_pages;"
temporal_rows_sql="SELECT count(*) FROM public.namespaces UNION ALL SELECT count(*) FROM public.executions;"

read_sql() {
  local container="$1" user="$2" database="$3" sql="$4"
  docker exec "$container" psql -X -v ON_ERROR_STOP=1 -U "$user" -d "$database" -t -A -c "$sql"
}
# The live databases may change after pg_dump takes its snapshot. Validate the
# restored snapshot itself, rather than comparing it with later live counts.
biz_restored="$(read_sql alegria_postgres postgres "$business_db" "$schema_sql")"
tm_restored="$(read_sql alegria_postgres_temporal temporal "$temporal_db" "$schema_sql")"
[ "$biz_restored" -gt 0 ] && [ "$tm_restored" -gt 0 ] || {
  echo "[restore_drill][FAIL] restored databases have no user tables" >&2; exit 1;
}
echo "[restore_drill][PASS] restored table counts: business=$biz_restored temporal=$tm_restored"
business_counts="$(read_sql alegria_postgres postgres "$business_db" "$business_rows_sql")"
temporal_counts="$(read_sql alegria_postgres_temporal temporal "$temporal_db" "$temporal_rows_sql")"
echo "[restore_drill][PASS] business key table row counts: $business_counts"
echo "[restore_drill][PASS] temporal key table row counts: $temporal_counts"
# Database dumps preserve object ownership and grants. Cluster-level roles
# must already exist, and service logins require a separate access check.
echo "[restore_drill][NOTE] provision cluster roles before cross-cluster recovery and verify service-role access" >&2
verified=1
