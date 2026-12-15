-- Existing CMS image bindings omit font. MediaUsageBindingV1 serializes
-- that optional field as JSON null. Project the same shape for existing and
-- new revisions so release checks can compare the entire snapshot exactly.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE OR REPLACE FUNCTION pipeline.read_astro_snapshot_v1(
    p_tenant TEXT,p_site_key TEXT,p_design_revision BIGINT,p_pages JSONB)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE v_site TEXT:='site|'||p_site_key;
    v_scope JSONB;v_design JSONB;v_design_media JSONB;
    v_pages JSONB;v_media JSONB;v_routes JSONB;v_history JSONB;v_result JSONB;
    v_requested BIGINT;v_resolved BIGINT;v_assets BIGINT;v_found BIGINT;
BEGIN
    IF coalesce(octet_length(p_tenant),0) NOT BETWEEN 1 AND 128
       OR coalesce(p_site_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(p_design_revision,0)<1
       OR jsonb_typeof(p_pages) IS DISTINCT FROM 'array'
       OR jsonb_array_length(p_pages) NOT BETWEEN 1 AND 512
       OR octet_length(p_pages::text)>262144
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership o
            JOIN site.site_project_revisions_v1 r ON r.site_context=o.context_key
            WHERE o.tenant_id=p_tenant AND o.context_key=v_site)
    THEN RAISE EXCEPTION 'Astro snapshot scope or selection denied' USING ERRCODE='AV001'; END IF;
    IF EXISTS(SELECT 1 FROM jsonb_array_elements(p_pages) s
        WHERE jsonb_typeof(s) IS DISTINCT FROM 'object'
           OR s IS DISTINCT FROM jsonb_build_object('page_key',s->'page_key','revision_id',s->'revision_id')
           OR jsonb_typeof(s->'page_key') IS DISTINCT FROM 'string'
           OR jsonb_typeof(s->'revision_id') IS DISTINCT FROM 'string'
           OR coalesce(octet_length(s->>'page_key'),0) NOT BETWEEN 1 AND 128
           OR coalesce(octet_length(s->>'revision_id'),0) NOT BETWEEN 1 AND 128)
    THEN RAISE EXCEPTION 'Astro exact page selection denied' USING ERRCODE='AV001'; END IF;
    v_requested:=jsonb_array_length(p_pages);
    IF (SELECT count(DISTINCT s->>'page_key') FROM jsonb_array_elements(p_pages) s)<>v_requested
    THEN RAISE EXCEPTION 'Astro duplicate page selection' USING ERRCODE='AV001'; END IF;
    v_scope:=jsonb_build_object('tenant_id',p_tenant,'site_key',p_site_key);
    SELECT jsonb_build_object('scope',v_scope,'summary',pipeline.site_design_summary_v1(d),'design',d.design),
           d.media_bindings
        INTO v_design,v_design_media
        FROM site.site_design_revisions_v1 d
        WHERE d.site_context=v_site AND d.revision=p_design_revision;
    IF NOT FOUND THEN RAISE EXCEPTION 'Astro design revision unavailable' USING ERRCODE='AV005'; END IF;
    -- Recover only applied decisions from the existing finalized release
    -- ledger; a planning row or upload acknowledgement alone is not history.
    SELECT coalesce(jsonb_agg(h.receipt ORDER BY
        (h.receipt#>>'{page,page_key}') COLLATE "C",
        (h.receipt#>>'{plan,revision}')::bigint),'[]'::jsonb)
        INTO v_history
        FROM (
            SELECT DISTINCT route.value AS receipt
            FROM pipeline.publishing_finalizations_v1 f
            JOIN pipeline.publishing_delivery_attempts_v1 d USING(delivery_key)
            JOIN pipeline.publishing_release_admissions_v1 a USING(admission_key)
            CROSS JOIN LATERAL jsonb_array_elements(a.approved_payload->'route_plans') route
            WHERE a.tenant_id=p_tenant AND a.context_key=v_site AND a.page_node_key IS NULL
              AND route.value#>>'{plan,action,kind}' IN ('move','retire')
        ) h;
    SELECT count(*),coalesce(jsonb_agg(jsonb_build_object(
        'url_path',effective.url_path,'locale',scope.locale,
        'template',NULL,'revision',jsonb_build_object(
            'page',v_scope||jsonb_build_object('page_key',n.page_node_key),
            'revision_id',r.revision_id,'number',r.authored_number,
            'base_revision_id',r.authored_base_revision_id,'principal',r.authored_principal,
            'reason',r.revision_reason,'content',r.body_payload,
            'dispatch_key',r.authored_dispatch_key,'input_sha256',r.authored_input_sha256),
        'media_bindings',coalesce((
            SELECT jsonb_agg(jsonb_build_object('font',NULL) || binding.value ORDER BY binding.position)
            FROM jsonb_array_elements(r.media_bindings) WITH ORDINALITY AS binding(value,position)
        ),'[]'::jsonb))
        ORDER BY effective.url_path COLLATE "C",n.page_node_key COLLATE "C"),'[]'::jsonb)
        INTO v_resolved,v_pages
        FROM jsonb_array_elements(p_pages) s
        JOIN site.page_nodes n ON n.page_node_key=s->>'page_key'
        JOIN site.cms_page_revisions r ON r.page_node_key=n.page_node_key
            AND r.revision_id=s->>'revision_id' AND r.authored_schema_revision=1
        CROSS JOIN LATERAL pipeline.authored_cms_page_scope_v1(v_site,n.page_node_key,p_tenant) scope
        LEFT JOIN LATERAL (
            SELECT m.revision,m.public_path,m.content_revision,m.action
            FROM site.page_route_revisions_v1 m
            WHERE m.site_context=v_site AND m.page_key=n.page_node_key
            ORDER BY m.revision DESC LIMIT 1
        ) route ON NOT EXISTS(SELECT 1 FROM jsonb_array_elements(v_history) h
            WHERE h#>>'{page,page_key}'=n.page_node_key
              AND (h#>>'{plan,revision}')::bigint=route.revision)
        CROSS JOIN LATERAL (
            SELECT rtrim(CASE WHEN route.action->>'kind'='move'
                THEN route.action->>'to_path' ELSE n.canonical_url_path END,'/')||'/' AS url_path
        ) effective
        -- A move projects the planned destination in the private preview,
        -- but only from the same authoritative live base. No public pointer
        -- is changed. Selected retired pages can still be inspected privately.
        WHERE route.action->>'kind' IS DISTINCT FROM 'move'
           OR EXISTS(SELECT 1 FROM pipeline.page_route_public_state_v1(
                v_site,n.page_node_key,p_tenant) live
                WHERE live.public_path=route.public_path
                  AND live.content_revision=route.content_revision);
    IF v_resolved<>v_requested
    THEN RAISE EXCEPTION 'Astro exact scoped authored revision unavailable' USING ERRCODE='AV005'; END IF;
    WITH pins AS (
        SELECT b->>'asset_key' AS asset_key,(b->>'revision')::bigint AS revision
            FROM jsonb_array_elements(v_design_media) b
        UNION
        SELECT b->>'asset_key',(b->>'revision')::bigint
            FROM jsonb_array_elements(v_pages) p
            CROSS JOIN LATERAL jsonb_array_elements(p->'media_bindings') b
    )
    SELECT count(*),count(m.receipt),
           coalesce(jsonb_agg(m.receipt ORDER BY pins.asset_key COLLATE "C",pins.revision)
               FILTER (WHERE m.receipt IS NOT NULL),'[]'::jsonb)
        INTO v_assets,v_found,v_media
        FROM pins LEFT JOIN site.media_library_revisions_v1 m
            ON m.site_context=v_site AND m.asset_key=pins.asset_key AND m.revision=pins.revision;
    IF v_assets<>v_found
    THEN RAISE EXCEPTION 'Astro pinned asset revision unavailable' USING ERRCODE='AV006'; END IF;
    -- Preserve the latest exact planning receipt for every affected page in
    -- this site, even when it is absent from the selected preview. This makes
    -- an intervening route decision change the same snapshot hash used by
    -- preparation, admission and delivery. Rendering is still independent.
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'page',v_scope||jsonb_build_object('page_key',r.page_key),
        'plan',jsonb_build_object('revision',r.revision,'public_path',r.public_path,
            'content_revision',r.content_revision,'action',r.action),
        'dispatch_key',r.dispatch_key) ORDER BY r.page_key COLLATE "C"),'[]'::jsonb)
        INTO v_routes
        FROM (
            SELECT DISTINCT ON (page_key COLLATE "C")
                page_key,revision,public_path,content_revision,action,dispatch_key
            FROM site.page_route_revisions_v1 WHERE site_context=v_site
            ORDER BY page_key COLLATE "C",revision DESC
        ) r
        WHERE NOT EXISTS(SELECT 1 FROM jsonb_array_elements(v_history) h
            WHERE h#>>'{page,page_key}'=r.page_key
              AND (h#>>'{plan,revision}')::bigint=r.revision);
    v_result:=jsonb_build_object('design',v_design,'design_media',v_design_media,
        'pages',v_pages,'media',v_media,'route_plans',v_routes,
        'published_route_plans',v_history);
    IF octet_length(v_result::text)>16777216
    THEN RAISE EXCEPTION 'Astro snapshot exceeds private build budget' USING ERRCODE='AV004'; END IF;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_astro_snapshot_v1(text,text,bigint,jsonb) FROM PUBLIC;

COMMIT;
