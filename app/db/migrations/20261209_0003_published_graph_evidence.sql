-- Immutable publication-link evidence, attached to the existing native
-- finalization. No second publication or graph authority is introduced.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE pipeline.publishing_finalizations_v1
    ADD COLUMN published_links_v1 JSONB CHECK (
        published_links_v1 IS NULL OR jsonb_typeof(published_links_v1)='object');

CREATE FUNCTION pipeline.pin_published_links_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_doc JSONB;v_proof JSONB;v_candidate TEXT;v_origin TEXT;v_pages JSONB;
    v_page JSONB;v_path TEXT;v_count BIGINT;
BEGIN
    IF NEW.published_links_v1 IS NOT NULL
    THEN RAISE EXCEPTION 'Publication link evidence must come from finalization' USING ERRCODE='AV001'; END IF;
    SELECT pa.manifest_json->'published_release_links_v1',v.result_payload,
           a.candidate_hash,a.origin
      INTO STRICT v_doc,v_proof,v_candidate,v_origin
      FROM pipeline.publishing_verification_receipts_v1 v
      JOIN pipeline.publishing_delivery_attempts_v1 d USING(delivery_key)
      JOIN pipeline.publishing_release_admissions_v1 a USING(admission_key)
      JOIN site.publish_artifacts pa ON pa.artifact_key='publishing-'||v.delivery_key
      WHERE v.delivery_key=NEW.delivery_key;
    -- Historical/private fixtures without link evidence are not evidence
    -- of an empty link set. The native runtime supplies it for new releases.
    IF v_doc IS NULL THEN RETURN NEW; END IF;
    v_pages:=v_doc->'pages';
    IF jsonb_typeof(v_doc) IS DISTINCT FROM 'object'
       OR v_doc->>'delivery_key' IS DISTINCT FROM NEW.delivery_key
       OR v_doc->>'verification_key' IS DISTINCT FROM v_proof#>>'{release,verification_key}'
       OR v_doc->>'candidate_hash' IS DISTINCT FROM v_candidate
       OR v_doc->>'origin' IS DISTINCT FROM v_origin
       OR jsonb_typeof(v_pages) IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'Publication link evidence identity differs' USING ERRCODE='AV001'; END IF;
    SELECT count(*) INTO v_count FROM jsonb_array_elements(v_proof->'observations') o
        WHERE o->>'relative_path' LIKE '%.html';
    IF jsonb_array_length(v_pages)=0 OR jsonb_array_length(v_pages)<>v_count
       OR (SELECT count(DISTINCT p->>'page_node_key') FROM jsonb_array_elements(v_pages) p)<>v_count
    THEN RAISE EXCEPTION 'Publication link evidence page coverage differs' USING ERRCODE='AV001'; END IF;
    FOR v_page IN SELECT value FROM jsonb_array_elements(v_pages) LOOP
        v_path:=CASE WHEN v_page->>'canonical_url_path'='/' THEN 'index.html'
            ELSE trim(both '/' FROM v_page->>'canonical_url_path')||'/index.html' END;
        IF coalesce(v_page->>'page_node_key','')=''
           OR coalesce(v_page->>'revision_id','')=''
           OR coalesce(v_page->>'canonical_url_path','') NOT LIKE '/%'
           OR v_page->>'canonical_url_path' LIKE '//%'
           OR jsonb_typeof(v_page->'targets') IS DISTINCT FROM 'array'
           OR jsonb_typeof(v_page->'inline_style_hashes') IS DISTINCT FROM 'array'
           OR jsonb_typeof(v_page->'media_files') IS DISTINCT FROM 'array'
           OR (SELECT count(*) FROM jsonb_array_elements(v_proof->'observations') o
                 WHERE o->>'relative_path'=v_path
                   AND o->>'http_status'='200'
                   AND o->>'content_hash'=v_page->>'html_sha256')<>1
           OR NOT EXISTS(SELECT 1 FROM site.cms_page_revisions r
                 JOIN site.cms_pages p ON p.page_node_key=r.page_node_key
                 WHERE r.page_node_key=v_page->>'page_node_key'
                   AND r.revision_id=v_page->>'revision_id'
                   AND p.current_revision_id=r.revision_id
                   AND p.current_status='published' AND r.revision_status='published'
                   AND trim(trailing '/' FROM p.canonical_url_path)
                       =trim(trailing '/' FROM v_page->>'canonical_url_path'))
        THEN RAISE EXCEPTION 'Publication link page not corroborated' USING ERRCODE='AV001'; END IF;
        IF EXISTS(SELECT 1 FROM jsonb_array_elements_text(v_page->'inline_style_hashes') h
                  WHERE h IS NULL OR h COLLATE "C" !~ '^[0-9a-f]{64}$')
           OR (SELECT count(DISTINCT h) FROM jsonb_array_elements_text(v_page->'inline_style_hashes') h)
                <>jsonb_array_length(v_page->'inline_style_hashes')
           OR EXISTS(SELECT 1 FROM jsonb_array_elements(v_page->'media_files') m
                WHERE coalesce(m->>'relative_path','')=''
                   OR m->>'relative_path' LIKE '%.html'
                   OR m->>'relative_path' IN ('sitemap.xml','robots.txt','alegria-static-manifest.json')
                   OR coalesce(m->>'content_hash','') COLLATE "C" !~ '^[0-9a-f]{64}$'
                   OR (SELECT count(*) FROM jsonb_array_elements(v_proof->'observations') o
                       WHERE o->>'relative_path'=m->>'relative_path'
                         AND o->>'http_status'='200'
                         AND o->>'content_hash'=m->>'content_hash')<>1)
           OR (SELECT count(DISTINCT m->>'relative_path') FROM jsonb_array_elements(v_page->'media_files') m)
                <>jsonb_array_length(v_page->'media_files')
        THEN RAISE EXCEPTION 'Publication resource evidence not corroborated' USING ERRCODE='AV001'; END IF;
        IF EXISTS(SELECT 1 FROM jsonb_array_elements(v_page->'targets') t
                WHERE t->>'page_node_key' IS NULL OR t->>'revision_id' IS NULL
                   OR t->>'page_node_key'=v_page->>'page_node_key'
                   OR NOT EXISTS(SELECT 1 FROM jsonb_array_elements(v_pages) p
                       WHERE p->>'page_node_key'=t->>'page_node_key'
                         AND p->>'revision_id'=t->>'revision_id'))
           OR (SELECT count(DISTINCT (t->>'page_node_key',t->>'revision_id'))
                FROM jsonb_array_elements(v_page->'targets') t)
                <>jsonb_array_length(v_page->'targets')
        THEN RAISE EXCEPTION 'Publication link target not corroborated' USING ERRCODE='AV001'; END IF;
    END LOOP;
    IF (SELECT count(DISTINCT trim(trailing '/' FROM p->>'canonical_url_path'))
            FROM jsonb_array_elements(v_pages) p)<>v_count
    THEN RAISE EXCEPTION 'Publication link paths are ambiguous' USING ERRCODE='AV001'; END IF;
    NEW.published_links_v1:=v_doc;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.pin_published_links_v1() FROM PUBLIC;
CREATE TRIGGER publishing_finalization_pins_links_v1
    BEFORE INSERT ON pipeline.publishing_finalizations_v1
    FOR EACH ROW EXECUTE FUNCTION pipeline.pin_published_links_v1();

-- Exact saved editorial references, not an assertion that a support
-- reference resolves to a verified knowledge or source revision. Both the
-- editorial and published readers use the same immutable revision payload.
CREATE FUNCTION pipeline.cms_graph_revision_v1(r site.cms_page_revisions)
RETURNS JSONB LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
SELECT jsonb_build_object(
    'revision_id',(r).revision_id,'revision_status',(r).revision_status,
    'freshness_class',(r).freshness_class,
    'body_sha256',encode(public.digest(convert_to((r).body_payload::text,'UTF8'),'sha256'),'hex'),
    'truth_snapshot_ref',NULLIF((r).traceability_manifest->>'truth_snapshot_ref',''),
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

-- Private read used only by the already admitted PostgreSQL graph source.
-- Select the last reservation per origin, not merely the last successful
-- receipt. An unresolved replacement or rollback cannot prove current links.
-- Never disclose foreign topic targets or silently choose between origins.
-- The pinned release, not the editor's current pointer or route, identifies
-- the observed public revision. A newer draft is not a public deployment.
CREATE FUNCTION pipeline.current_verified_topic_links_v1(p_tenant TEXT,p_context TEXT)
RETURNS SETOF JSONB LANGUAGE sql STABLE SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
WITH owned AS (
    SELECT p.page_node_key
    FROM site.cms_pages p
    JOIN site.site_scopes s ON s.scope_signature=p.scope_signature
    JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
    WHERE (s.context_key=p_context OR 'site|'||s.site_key=p_context)
        AND s.subject_kind='topic' AND o.tenant_id=p_tenant
), releases AS (
    SELECT f.published_links_v1 AS evidence
    FROM pipeline.publishing_delivery_attempts_v1 d
    JOIN pipeline.publishing_release_admissions_v1 a USING(admission_key)
    JOIN pipeline.publishing_finalizations_v1 f USING(delivery_key)
    WHERE a.tenant_id=p_tenant AND f.published_links_v1 IS NOT NULL
      AND NOT EXISTS(SELECT 1 FROM pipeline.publishing_delivery_attempts_v1 newer
          WHERE newer.origin=d.origin AND
              (newer.reserved_at,newer.delivery_key)>(d.reserved_at,d.delivery_key))
      AND NOT EXISTS(SELECT 1 FROM pipeline.publishing_rollback_attempts_v1 ra
          WHERE ra.delivery_key=d.delivery_key)
), matching AS (
    SELECT o.page_node_key,e.evidence,p.page,
           pipeline.cms_graph_revision_v1(r) AS revision,
           count(*) OVER(PARTITION BY o.page_node_key) AS origin_count
    FROM releases e
    CROSS JOIN LATERAL jsonb_array_elements(e.evidence->'pages') AS p(page)
    JOIN owned o ON o.page_node_key=p.page->>'page_node_key'
    JOIN site.cms_page_revisions r ON r.page_node_key=o.page_node_key
        AND r.revision_id=p.page->>'revision_id'
)
SELECT jsonb_build_object(
    'page_key',m.page_node_key,'revision_id',m.page->>'revision_id',
    'revision',m.revision,
    'delivery_key',m.evidence->>'delivery_key','verification_key',m.evidence->>'verification_key',
    'candidate_hash',m.evidence->>'candidate_hash','html_sha256',m.page->>'html_sha256',
    'inline_style_hashes',m.page->'inline_style_hashes',
    'media_files',m.page->'media_files',
    'targets',COALESCE((
        SELECT jsonb_agg(t.target ORDER BY t.target->>'page_node_key' COLLATE "C")
        FROM jsonb_array_elements(m.page->'targets') AS t(target)
        JOIN matching target ON target.page_node_key=t.target->>'page_node_key'
            AND target.page->>'revision_id'=t.target->>'revision_id'
            AND target.evidence->>'delivery_key'=m.evidence->>'delivery_key'
            AND target.origin_count=1
    ),'[]'::jsonb))
FROM matching m WHERE m.origin_count=1;
$$;
REVOKE ALL ON FUNCTION pipeline.current_verified_topic_links_v1(TEXT,TEXT) FROM PUBLIC;

COMMIT;
