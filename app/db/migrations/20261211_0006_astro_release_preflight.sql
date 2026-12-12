-- Share the existing authored editorial approval lookup with the publication
-- owner. This is a private observation, not an execution grant or a publish.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.read_cms_authored_approval_v1(
    v_tenant TEXT,v_site TEXT,v_key TEXT,v_id TEXT,v_allow_published BOOLEAN DEFAULT FALSE)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE v_page JSONB:=jsonb_build_object('tenant_id',v_tenant,
        'site_key',split_part(v_site,'|',2),'page_key',v_key);
    v_row site.cms_page_revisions%ROWTYPE;v_event site.cms_publish_events%ROWTYPE;
BEGIN
    IF NOT EXISTS(SELECT 1 FROM pipeline.authored_cms_page_scope_v1(v_site,v_key,v_tenant))
    THEN RAISE EXCEPTION 'CMS approved scope denied' USING ERRCODE='AV001'; END IF;
    -- An unchanged live revision may participate in a complete site release
    -- even when a newer draft exists. The ordinary editorial selector still
    -- requires the latest approved working revision, not a historical one.
    SELECT * INTO v_row FROM site.cms_page_revisions r
        WHERE r.page_node_key=v_key AND r.revision_id=v_id AND r.authored_schema_revision=1
          AND ((r.revision_status='approved' AND NOT EXISTS(
                  SELECT 1 FROM site.cms_page_revisions newer
                  WHERE newer.page_node_key=v_key AND newer.authored_schema_revision=1
                    AND newer.authored_number>r.authored_number))
               OR (v_allow_published IS TRUE AND r.revision_status='published' AND EXISTS(
                  SELECT 1 FROM site.cms_pages p
                  WHERE p.page_node_key=v_key AND p.current_revision_id=v_id
                    AND p.current_status='published' AND p.published_at IS NOT NULL)));
    IF NOT FOUND
    THEN RAISE EXCEPTION 'CMS revision is neither the approved working revision nor the exact eligible live revision' USING ERRCODE='AV005'; END IF;
    SELECT * INTO v_event FROM site.cms_publish_events
        WHERE page_node_key=v_key AND revision_id=v_id AND payload_version='cms_authored_review@1'
        ORDER BY (event_payload->>'review_number')::bigint DESC LIMIT 1;
    IF NOT FOUND OR v_event.event_payload#>>'{request,action}' IS DISTINCT FROM 'approve'
       OR v_event.event_payload->>'status' IS DISTINCT FROM 'approved'
       OR v_event.event_payload->>'revision_input_sha256' IS DISTINCT FROM v_row.authored_input_sha256
       OR NOT EXISTS(SELECT 1 FROM site.cms_approval_decisions d
          WHERE d.page_node_key=v_key AND d.revision_id=v_id AND d.actor_role='authored_editor'
            AND d.decision='approved' AND d.decision_payload->>'review_event'=v_event.event_key
            AND d.decision_payload->>'principal_id'=v_event.event_payload->>'principal'
            AND d.decision_payload->>'revision_input_sha256'=v_row.authored_input_sha256)
    THEN RAISE EXCEPTION 'CMS approval receipt invalid' USING ERRCODE='AV003'; END IF;
    RETURN jsonb_build_object('revision',jsonb_build_object('page',v_page,'revision_id',v_id,
        'number',v_row.authored_number,'base_revision_id',v_row.authored_base_revision_id,
        'principal',v_row.authored_principal,'reason',v_row.revision_reason,'content',v_row.body_payload,
        'dispatch_key',v_row.authored_dispatch_key,'input_sha256',v_row.authored_input_sha256),
        'decision',v_event.event_payload,
        'evidence',pipeline.resolve_cms_content_evidence_v1(v_row.body_payload,v_site,v_tenant,TRUE));
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_cms_authored_approval_v1(text,text,text,text,boolean) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.select_cms_authored_approved_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_page JSONB;v_site TEXT;v_key TEXT;v_id TEXT;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 16384
    THEN RAISE EXCEPTION 'CMS approved selector denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_page:=v_input->'page';v_site:='site|'||(v_page->>'site_key');v_key:=v_page->>'page_key';
    v_id:=v_input->>'revision_id';
    IF v_page->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(octet_length(v_key),0) NOT BETWEEN 1 AND 128
       OR coalesce(octet_length(v_id),0) NOT BETWEEN 1 AND 128
    THEN RAISE EXCEPTION 'CMS approved selector shape denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'cms.content.approved','postgres_store','postgres.cms.content.approved','cms.content.approved_request');
    PERFORM 1 FROM site.page_nodes WHERE page_node_key=v_key FOR SHARE;
    RETURN pipeline.read_cms_authored_approval_v1(v_tenant,v_site,v_key,v_id);
END;
$$;

-- Reobserve the exact persisted snapshot, current design, working revisions,
-- actual editorial approval events, and current pinned media rights in one
-- statement. The runtime still verifies the physical artifact and typed
-- evidence material. The result cannot authorize public delivery.
CREATE FUNCTION pipeline.read_astro_release_preflight_v1(
    p_tenant TEXT,p_site_key TEXT,p_design_revision BIGINT,p_pages JSONB,p_snapshot JSONB)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE v_site TEXT:='site|'||p_site_key;v_snapshot JSONB;v_page JSONB;
    v_approval JSONB;v_approvals JSONB:='[]'::jsonb;v_asset JSONB;
    v_latest site.media_library_revisions_v1%ROWTYPE;
    v_now BIGINT:=floor(extract(epoch FROM statement_timestamp()))::bigint;
BEGIN
    v_snapshot:=pipeline.read_astro_snapshot_v1(p_tenant,p_site_key,p_design_revision,p_pages);
    IF p_snapshot IS DISTINCT FROM v_snapshot
    THEN RAISE EXCEPTION 'Astro release snapshot no longer exact' USING ERRCODE='AV005'; END IF;
    IF p_design_revision IS DISTINCT FROM (SELECT max(revision)
        FROM site.site_design_revisions_v1 WHERE site_context=v_site)
    THEN RAISE EXCEPTION 'Astro release design is not current' USING ERRCODE='AV005'; END IF;

    -- Do not accidentally remove an existing live page by publishing a
    -- subset. Route changes need explicit route-plan handling, not a stale
    -- route silently reintroduced from the private snapshot.
    IF EXISTS(
        SELECT 1 FROM site.cms_pages c
        JOIN site.site_scopes s ON s.scope_signature=c.scope_signature
        JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
        WHERE s.site_key=p_site_key AND o.tenant_id=p_tenant
          AND c.current_status='published' AND c.published_at IS NOT NULL
          AND NOT EXISTS(SELECT 1 FROM jsonb_array_elements(p_pages) x
              WHERE x->>'page_key'=c.page_node_key)
          AND NOT EXISTS(SELECT 1 FROM jsonb_array_elements(v_snapshot->'route_plans') r
              WHERE r#>>'{page,page_key}'=c.page_node_key
                AND r#>>'{plan,action,kind}'='retire')
    ) THEN RAISE EXCEPTION 'Astro release omits an existing published page' USING ERRCODE='AV005'; END IF;
    -- The pending decision must still bind the actual live page/revision.
    -- A move requires its selected destination, a retire requires omission.
    IF EXISTS(
        SELECT 1 FROM jsonb_array_elements(v_snapshot->'route_plans') r
        WHERE r#>>'{plan,action,kind}' IN ('move','retire') AND (
            NOT EXISTS(SELECT 1 FROM pipeline.page_route_public_state_v1(
                    v_site,r#>>'{page,page_key}',p_tenant) live
                WHERE live.public_path=r#>>'{plan,public_path}'
                  AND live.content_revision=r#>>'{plan,content_revision}')
            OR (r#>>'{plan,action,kind}'='move' AND NOT EXISTS(
                SELECT 1 FROM jsonb_array_elements(v_snapshot->'pages') p
                WHERE p#>>'{revision,page,page_key}'=r#>>'{page,page_key}'
                  AND rtrim(p->>'url_path','/')=rtrim(r#>>'{plan,action,to_path}','/')))
            OR (r#>>'{plan,action,kind}'='retire' AND EXISTS(
                SELECT 1 FROM jsonb_array_elements(p_pages) p
                WHERE p->>'page_key'=r#>>'{page,page_key}'))))
    THEN RAISE EXCEPTION 'Astro release route selection or live base differs' USING ERRCODE='AV005'; END IF;

    FOR v_page IN SELECT value FROM jsonb_array_elements(v_snapshot->'pages')
    LOOP
        v_approval:=pipeline.read_cms_authored_approval_v1(
            p_tenant,v_site,v_page#>>'{revision,page,page_key}',v_page#>>'{revision,revision_id}',TRUE);
        IF v_approval->'revision' IS DISTINCT FROM v_page->'revision'
        THEN RAISE EXCEPTION 'Astro release approval identity differs' USING ERRCODE='AV003'; END IF;
        v_approvals:=v_approvals||jsonb_build_array(v_approval);
        IF octet_length(v_approvals::text)>16777216
        THEN RAISE EXCEPTION 'Astro release approval evidence budget exceeded' USING ERRCODE='AV004'; END IF;
    END LOOP;

    FOR v_asset IN SELECT value FROM jsonb_array_elements(v_snapshot->'media')
    LOOP
        SELECT * INTO v_latest FROM site.media_library_revisions_v1
            WHERE site_context=v_site AND asset_key=v_asset#>>'{asset,draft,asset_key}'
            ORDER BY revision DESC LIMIT 1;
        IF NOT FOUND OR v_latest.receipt IS DISTINCT FROM v_asset
           OR NOT pipeline.media_rights_eligible_v1(v_latest.receipt#>'{asset,draft,rights}',v_now)
        THEN RAISE EXCEPTION 'Astro release media revision or current rights denied' USING ERRCODE='AV007'; END IF;
    END LOOP;
    RETURN v_approvals;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_astro_release_preflight_v1(text,text,bigint,jsonb,jsonb) FROM PUBLIC;

COMMIT;
