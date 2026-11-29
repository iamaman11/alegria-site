# Sourced by the restore commands and isolated drill.

restore_business_dump() {
  docker exec -i -e PGPASSWORD=postgres_password alegria_postgres \
    psql -X -v ON_ERROR_STOP=1 --single-transaction -U postgres -d "$1" \
    -c 'DROP SCHEMA IF EXISTS raw, kb, extracted, verified, system, pipeline, site, serp, monitoring CASCADE' \
    -f - < "$2"
}

restore_temporal_dump() {
  docker exec -i -e PGPASSWORD=temporal_password alegria_postgres_temporal \
    psql -X -v ON_ERROR_STOP=1 --single-transaction -U temporal -d "$1" \
    -c 'DROP SCHEMA IF EXISTS public CASCADE; CREATE SCHEMA public' -f - < "$2"
}
