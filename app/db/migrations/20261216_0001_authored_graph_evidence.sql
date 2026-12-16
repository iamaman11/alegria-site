-- Preserve exact authored citations alongside generated editorial evidence.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE OR REPLACE FUNCTION pipeline.cms_graph_revision_v1(r site.cms_page_revisions)
RETURNS JSONB LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
SELECT jsonb_build_object(
    'revision_id',(r).revision_id,'revision_status',(r).revision_status,
    'freshness_class',(r).freshness_class,
    'body_sha256',encode(public.digest(convert_to((r).body_payload::text,'UTF8'),'sha256'),'hex'),
    'truth_snapshot_ref',NULLIF((r).traceability_manifest->>'truth_snapshot_ref',''),
    -- Only authored revisions have passed the CMS owner's exact receipt check.
    -- Do not infer proof from free text or legacy content with similar fields.
    'authored_knowledge',CASE WHEN (r).authored_dispatch_key IS NOT NULL THEN
        COALESCE((
            SELECT jsonb_agg(DISTINCT ref ORDER BY ref)
            FROM (
                SELECT e.ref FROM jsonb_array_elements((r).body_payload->'blocks') b
                CROSS JOIN LATERAL jsonb_array_elements(b->'evidence') e(ref)
                UNION ALL
                SELECT b#>'{body,source}' FROM jsonb_array_elements((r).body_payload->'blocks') b
                WHERE b#>>'{body,kind}'='quote'
            ) refs WHERE ref->>'kind'='knowledge'
        ),'[]'::jsonb) ELSE '[]'::jsonb END,
    'confirmed_knowledge',pipeline.cms_graph_confirmed_knowledge_v1(r),
    'section_template_bindings',COALESCE(
        NULLIF((r).traceability_manifest#>'{traceability_manifest,section_template_bindings}','null'::jsonb),
        '[]'::jsonb),
    'support_evidence',COALESCE((
        SELECT jsonb_agg(jsonb_build_object(
            'support_ref',e.value->>'support_ref','content_hash',e.value->>'content_hash')
            ORDER BY e.value->>'support_ref' COLLATE "C")
        FROM jsonb_array_elements(COALESCE(
            NULLIF((r).traceability_manifest#>'{traceability_manifest,support_evidence}','null'::jsonb),
            '[]'::jsonb)) e(value)
    ),'[]'::jsonb),
    'support_refs',COALESCE((
        SELECT jsonb_agg(DISTINCT ref.value ORDER BY ref.value)
        FROM jsonb_array_elements(COALESCE(
            NULLIF((r).body_payload->'claim_ledger','null'::jsonb),'[]'::jsonb)) claim(value)
        CROSS JOIN LATERAL jsonb_array_elements(COALESCE(
            NULLIF(claim.value->'support_refs','null'::jsonb),'[]'::jsonb)) ref(value)
    ),'[]'::jsonb));
$$;
REVOKE ALL ON FUNCTION pipeline.cms_graph_revision_v1(site.cms_page_revisions) FROM PUBLIC;

COMMIT;
