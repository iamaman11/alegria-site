-- Run only against the isolated acceptance database as its fixture installer.
-- snapshot_id identifies a completed K12 review window in that database.
BEGIN;
SET LOCAL statement_timeout = '15s';
SET LOCAL lock_timeout = '5s';

-- A frozen window cannot store the same row position twice.
DO $$
DECLARE fixture_id uuid := gen_random_uuid();
BEGIN
    BEGIN
        INSERT INTO pipeline.knowledge_window_items_v2 (id, position, item)
        VALUES (fixture_id, 0, '{}'), (fixture_id, 0, '{}');
        RAISE EXCEPTION 'Duplicate window position was accepted';
    EXCEPTION WHEN unique_violation THEN
        RAISE NOTICE 'duplicate_position=refused';
    END;
END;
$$;

-- Install an already-expired reference and a deliberately incomplete test
-- payload. Existing windows, triggers and checks stay in place.
WITH source AS MATERIALIZED (
    SELECT * FROM pipeline.knowledge_windows_v2
    WHERE id = :'snapshot_id'::uuid
      AND operation = 'knowledge.verified.search' AND selection ? 'review'
      AND (reference->>'count')::int >= 3
      AND (reference->>'expires_at')::bigint > extract(epoch FROM now())::bigint
), fixtures AS MATERIALIZED (
    SELECT source.*, kind, gen_random_uuid() AS new_id
    FROM source CROSS JOIN (VALUES ('expired'), ('missing')) AS fixture(kind)
), payload AS (
    INSERT INTO pipeline.knowledge_window_items_v2 (id, position, item)
    SELECT f.new_id, i.position, i.item
    FROM fixtures f JOIN pipeline.knowledge_window_items_v2 i ON i.id = f.id
    WHERE f.kind = 'missing' AND i.position <> 1
    RETURNING id
), headers AS (
    INSERT INTO pipeline.knowledge_windows_v2
        (id, run_id, instance, tenant_id, context_key, operation, selection, assessed_at, reference)
    SELECT new_id, run_id, 'fixture-' || kind || '-' || new_id,
        tenant_id, context_key, operation, selection,
        CASE WHEN kind = 'expired' THEN extract(epoch FROM now())::bigint - 90000 ELSE assessed_at END,
        reference || jsonb_build_object('snapshot_id', new_id, 'expires_at',
            CASE WHEN kind = 'expired' THEN extract(epoch FROM now())::bigint - 3600
                 ELSE (reference->>'expires_at')::bigint END)
    FROM fixtures CROSS JOIN (SELECT count(*) FROM payload) AS written
    WHERE written.count = (fixtures.reference->>'count')::int - 1
    RETURNING reference
)
SELECT json_object_agg(
    CASE WHEN (reference->>'expires_at')::bigint <= extract(epoch FROM now()) THEN 'expired' ELSE 'missing' END,
    reference)
FROM headers;
COMMIT;
