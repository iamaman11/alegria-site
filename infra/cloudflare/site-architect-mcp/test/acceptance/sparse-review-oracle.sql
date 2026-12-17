-- Read-only comparison for the sparse Stage 2.5 D fixture.
-- Pass the run ID from the MCP diagnostics to psql as -v run_id=...
WITH frozen AS (
    SELECT id, context_key, selection #> '{window,edition}' AS edition
    FROM pipeline.knowledge_windows_v2
    WHERE run_id = :'run_id'::uuid AND operation = 'knowledge.verified.search'
      AND selection ? 'review'
), expected AS (
    SELECT row_number() OVER (ORDER BY v.claim_key COLLATE "C") - 1 AS position,
           v.claim_key,
           c.candidate_doc -> 'claim' AS claim,
           v.revision,
           v.candidate_revision
    FROM frozen f
    JOIN kb.verified_knowledge_revisions_v1 v
      ON v.context_key = f.context_key AND v.edition_key = f.edition
    JOIN kb.knowledge_candidate_revisions_v1 c
      ON c.context_key = v.context_key AND c.edition_key = v.edition_key
      AND c.claim_key = v.claim_key AND c.revision = v.candidate_revision
), actual AS (
    SELECT i.position, i.item -> 'claim' AS claim,
           (i.item ->> 'revision')::int AS revision,
           (i.item ->> 'candidate_revision')::int AS candidate_revision
    FROM frozen f JOIN pipeline.knowledge_window_items_v2 i ON i.id = f.id
), pairs AS (
    SELECT l.claim_key AS left_claim_key, r.claim_key AS right_claim_key
    FROM expected l JOIN expected r ON l.position < r.position
      AND l.claim -> 'subject' = r.claim -> 'subject'
      AND l.claim ->> 'predicate_key' = r.claim ->> 'predicate_key'
)
SELECT json_build_object(
    'snapshots', (SELECT count(*) FROM frozen),
    'rows', (SELECT count(*) FROM actual),
    'missing', count(*) FILTER (WHERE a.position IS NULL),
    'extra', count(*) FILTER (WHERE e.position IS NULL),
    'different', count(*) FILTER (WHERE a.position IS NOT NULL AND e.position IS NOT NULL
        AND (a.claim, a.revision, a.candidate_revision)
            IS DISTINCT FROM (e.claim, e.revision, e.candidate_revision)),
    'pairs', (SELECT coalesce(json_agg(p ORDER BY left_claim_key, right_claim_key), '[]'::json) FROM pairs p)
)
FROM expected e FULL JOIN actual a USING (position);
