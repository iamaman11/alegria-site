-- Current knowledge includes the time of each freshness check. Preserve
-- the live timestamp for the typed reader, but compare the eligibility at
-- that instant across admission, reservation and finalization. Never edit
-- the persisted approval, source observation or the immutable release ledger.
BEGIN;
SET LOCAL lock_timeout='5s';

-- Pure JSON transformation over caller-provided evidence, without table access.
CREATE FUNCTION pipeline.astro_approval_identity_v1(p_approvals JSONB)
RETURNS JSONB LANGUAGE plpgsql IMMUTABLE STRICT SET search_path=pg_catalog AS $$
DECLARE
    page JSONB; item JSONB; admission JSONB;
    evidence JSONB; result JSONB:='[]'::jsonb;
    observed BIGINT; evaluated BIGINT; ttl BIGINT;
BEGIN
    FOR page IN SELECT value FROM jsonb_array_elements(p_approvals)
    LOOP
        evidence:='[]'::jsonb;
        FOR item IN SELECT value FROM jsonb_array_elements(page->'evidence')
        LOOP
            admission:=item#>'{material,knowledge,current_admission}';
            IF jsonb_typeof(admission)='object' THEN
                observed:=(admission#>>'{basis,observed_at_utc_seconds}')::bigint;
                evaluated:=(admission->>'evaluated_at_utc_seconds')::bigint;
                ttl:=(admission#>>'{policy,policy,freshness_ttl_days}')::bigint*86400;
                -- Match source_freshness_finding, including the exclusive TTL.
                IF observed IS NULL OR observed<=0 OR evaluated IS NULL OR evaluated<observed
                    OR ttl IS NULL OR evaluated-observed>=ttl
                THEN RAISE EXCEPTION 'Astro knowledge is not current' USING ERRCODE='AV005'; END IF;
                item:=item #- '{material,knowledge,current_admission,evaluated_at_utc_seconds}';
            END IF;
            evidence:=evidence||jsonb_build_array(item);
        END LOOP;
        result:=result||jsonb_build_array(jsonb_set(page,'{evidence}',evidence,false));
    END LOOP;
    RETURN result;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.record_astro_publishing_admission_v1(
    p_tenant TEXT,p_context TEXT,p_origin TEXT,p_manifest_hash TEXT,
    p_snapshot_hash TEXT,p_approval_hash TEXT,p_selection JSONB,
    p_snapshot JSONB,p_approvals JSONB,p_expected JSONB,
    p_request JSONB,p_prepared_content_hash TEXT,p_route_effects JSONB)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    v_site TEXT;v_current JSONB;v_payload JSONB;v_result JSONB;v_key TEXT;
    prior pipeline.publishing_release_admissions_v1%ROWTYPE;
BEGIN
    v_site:=p_selection#>>'{scope,site_key}';
    IF current_setting('transaction_isolation')<>'read committed'
        OR p_tenant IS NULL OR p_context IS DISTINCT FROM 'site|'||v_site
        OR p_selection#>>'{scope,tenant_id}' IS DISTINCT FROM p_tenant
        OR coalesce(v_site,'') !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
        OR coalesce(p_origin,'') !~ '^https://[a-zA-Z0-9.-]+$'
        OR coalesce(p_manifest_hash,'') !~ '^[0-9a-f]{64}$'
        OR coalesce(p_snapshot_hash,'') !~ '^[0-9a-f]{64}$'
        OR coalesce(p_approval_hash,'') !~ '^[0-9a-f]{64}$'
        OR coalesce(p_prepared_content_hash,'') !~ '^[0-9a-f]{64}$'
        OR jsonb_typeof(p_request) IS DISTINCT FROM 'object'
        OR p_request#>'{prepared,scope}' IS DISTINCT FROM p_selection->'scope'
        OR p_request#>>'{prepared,snapshot_hash}' IS DISTINCT FROM p_snapshot_hash
        OR p_request->>'delivery_manifest_hash' IS DISTINCT FROM p_manifest_hash
        OR jsonb_typeof(p_expected) IS DISTINCT FROM 'array'
        OR jsonb_array_length(p_expected) NOT BETWEEN 1 AND 1024
        OR octet_length(p_expected::text)>524288
        OR jsonb_typeof(p_route_effects) IS DISTINCT FROM 'array'
        OR jsonb_array_length(p_route_effects)>1024
        OR octet_length(p_route_effects::text)>524288
    THEN RAISE EXCEPTION 'Astro admission input denied' USING ERRCODE='AV001'; END IF;
    IF NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership o
        WHERE o.context_key=p_context AND o.tenant_id=p_tenant)
    THEN RAISE EXCEPTION 'Astro admission scope denied' USING ERRCODE='AV001'; END IF;
    -- The trusted owner verifies typed approval evidence and physical bytes.
    -- Reobserve the exact SQL state before recording its immutable admission.
    v_current:=pipeline.read_astro_release_preflight_v1(p_tenant,v_site,
        (p_selection->>'design_revision')::bigint,p_selection->'pages',p_snapshot);
    IF pipeline.astro_approval_identity_v1(v_current) IS DISTINCT FROM pipeline.astro_approval_identity_v1(p_approvals)
    THEN RAISE EXCEPTION 'Astro admission approval changed' USING ERRCODE='AV005'; END IF;
    -- Verify coverage of the Rust owner's typed effect projection against
    -- the exact applied history and pending decisions before admitting it.
    -- This is a private database invariant, not another renderer.
    IF EXISTS(
        WITH routes AS (
            SELECT value AS r FROM jsonb_array_elements(
                (p_snapshot->'published_route_plans')||(p_snapshot->'route_plans'))
            WHERE value#>>'{plan,action,kind}' IN ('move','retire')
        ), expected AS (
            SELECT CASE WHEN EXISTS(SELECT 1 FROM routes t
                WHERE t.r#>>'{page,page_key}'=r.r#>>'{page,page_key}'
                  AND t.r#>>'{plan,action,kind}'='retire')
            THEN jsonb_build_object('kind','gone','path',
                CASE WHEN r.r#>>'{plan,public_path}'='/' THEN '/'
                    ELSE rtrim(r.r#>>'{plan,public_path}','/') END)
            ELSE jsonb_build_object('kind','permanent_redirect','from_path',
                CASE WHEN r.r#>>'{plan,public_path}'='/' THEN '/'
                    ELSE rtrim(r.r#>>'{plan,public_path}','/') END,
                'to_path',(SELECT CASE WHEN p->>'url_path'='/' THEN '/'
                    ELSE rtrim(p->>'url_path','/') END
                    FROM jsonb_array_elements(p_snapshot->'pages') p
                    WHERE p#>>'{revision,page,page_key}'=r.r#>>'{page,page_key}'))
            END AS effect FROM routes r
        )
        SELECT 1 FROM (
            (SELECT effect FROM expected EXCEPT ALL SELECT value FROM jsonb_array_elements(p_route_effects))
            UNION ALL
            (SELECT value FROM jsonb_array_elements(p_route_effects) EXCEPT ALL SELECT effect FROM expected)
        ) mismatch)
    THEN RAISE EXCEPTION 'Astro route effect coverage differs' USING ERRCODE='AV001'; END IF;
    v_payload:=jsonb_build_object('selection',p_selection,'route_effects',p_route_effects,
        'route_plans',p_snapshot->'route_plans',
        'snapshot_sha256',encode(public.digest(p_snapshot::text,'sha256'),'hex'),
        'approvals_sha256',encode(public.digest(pipeline.astro_approval_identity_v1(v_current)::text,'sha256'),'hex'));
    v_key:=encode(public.digest(jsonb_build_array(
        'publishing-admission-v1',p_tenant,p_context,p_manifest_hash)::text,'sha256'),'hex');
    v_result:=jsonb_build_object('admission_key',v_key,'origin',p_origin,
        'request',p_request,'prepared_content_hash',p_prepared_content_hash,
        'approval_hash',p_approval_hash);
    PERFORM pg_advisory_xact_lock(hashtextextended('publishing-admission|'||v_key,0));
    SELECT * INTO prior FROM pipeline.publishing_release_admissions_v1
        WHERE admission_key=v_key;
    IF FOUND THEN
        IF prior.tenant_id IS DISTINCT FROM p_tenant
            OR prior.context_key IS DISTINCT FROM p_context
            OR prior.origin IS DISTINCT FROM p_origin
            OR prior.candidate_hash IS DISTINCT FROM p_manifest_hash
            OR prior.approved_payload IS DISTINCT FROM v_payload
            OR prior.expected_observations IS DISTINCT FROM p_expected
            OR prior.result_payload IS DISTINCT FROM v_result
        THEN RAISE EXCEPTION 'Astro admission replay mismatch' USING ERRCODE='AV003'; END IF;
        RETURN prior.result_payload;
    END IF;
    INSERT INTO pipeline.publishing_release_admissions_v1(
        admission_key,tenant_id,context_key,origin,candidate_hash,
        approved_payload,expected_observations,result_payload)
    VALUES(v_key,p_tenant,p_context,p_origin,p_manifest_hash,v_payload,p_expected,v_result);
    RETURN v_result;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.reserve_publishing_delivery_v1(
    p_tenant TEXT,p_context TEXT,p_origin TEXT,p_admission JSONB,p_run UUID)
RETURNS TABLE(delivery_key TEXT,newly_reserved BOOLEAN)
LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    a pipeline.publishing_release_admissions_v1%ROWTYPE;
    v_key TEXT;v_existing TEXT;v_selected JSONB;v_previous TEXT;
    v_selection JSONB;v_snapshot JSONB;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR p_run IS NULL OR p_admission IS NULL OR jsonb_typeof(p_admission)<>'object'
    THEN RAISE EXCEPTION 'publishing delivery input denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO a FROM pipeline.publishing_release_admissions_v1
        WHERE admission_key=p_admission->>'admission_key';
    IF NOT FOUND OR a.tenant_id IS DISTINCT FROM p_tenant
       OR a.context_key IS DISTINCT FROM p_context OR a.origin IS DISTINCT FROM p_origin
       OR a.result_payload IS DISTINCT FROM p_admission
    THEN RAISE EXCEPTION 'publishing exact admission missing' USING ERRCODE='AV001'; END IF;
    -- An installed site's origin is not a mutable caller choice. Serialize
    -- first reservations of the same site even if configurations differ.
    IF a.page_node_key IS NOT NULL THEN
        RAISE EXCEPTION 'retired page publication admission' USING ERRCODE='AV001';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('publishing-site|'||p_context,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('publishing-origin|'||p_origin,0));
    v_selection:=a.approved_payload->'selection';
    IF EXISTS(
        SELECT 1 FROM pipeline.publishing_delivery_attempts_v1 d
        JOIN pipeline.publishing_release_admissions_v1 other ON other.admission_key=d.admission_key
        WHERE other.page_node_key IS NULL AND other.context_key=p_context
          AND other.tenant_id=p_tenant AND d.origin IS DISTINCT FROM p_origin)
    THEN RAISE EXCEPTION 'Astro site has another reserved public origin' USING ERRCODE='AV001'; END IF;
    -- The same origin cannot be reserved by another site or tenant.
    -- Existing page admissions must resolve to this canonical site.
    IF EXISTS(
        SELECT 1 FROM pipeline.publishing_delivery_attempts_v1 d
        JOIN pipeline.publishing_release_admissions_v1 other ON other.admission_key=d.admission_key
        WHERE d.origin=p_origin AND (
            other.tenant_id IS DISTINCT FROM p_tenant
            OR (other.page_node_key IS NULL AND other.context_key IS DISTINCT FROM p_context)
            OR (other.page_node_key IS NOT NULL AND NOT EXISTS(
                SELECT 1 FROM site.site_scopes s WHERE s.scope_signature=other.scope_signature
                AND s.site_key=v_selection#>>'{scope,site_key}'))))
    THEN RAISE EXCEPTION 'Astro origin belongs to another site' USING ERRCODE='AV001'; END IF;
    v_snapshot:=pipeline.read_astro_snapshot_v1(p_tenant,
        v_selection#>>'{scope,site_key}',(v_selection->>'design_revision')::bigint,
        v_selection->'pages');
    IF encode(public.digest(v_snapshot::text,'sha256'),'hex')
        IS DISTINCT FROM a.approved_payload->>'snapshot_sha256'
    THEN RAISE EXCEPTION 'Astro snapshot no longer current' USING ERRCODE='AV005'; END IF;
    v_selected:=pipeline.read_astro_release_preflight_v1(p_tenant,
        v_selection#>>'{scope,site_key}',(v_selection->>'design_revision')::bigint,
        v_selection->'pages',v_snapshot);
    IF encode(public.digest(pipeline.astro_approval_identity_v1(v_selected)::text,'sha256'),'hex')
        IS DISTINCT FROM a.approved_payload->>'approvals_sha256'
    THEN RAISE EXCEPTION 'Astro approval no longer current' USING ERRCODE='AV005'; END IF;
    SELECT d.delivery_key INTO v_existing FROM pipeline.publishing_delivery_attempts_v1 d
        WHERE d.admission_key=a.admission_key;
    IF FOUND THEN RETURN QUERY SELECT v_existing,FALSE; RETURN; END IF;
    IF EXISTS(SELECT 1 FROM pipeline.publishing_delivery_attempts_v1 d
        WHERE d.origin=p_origin AND (
            (NOT EXISTS (SELECT 1 FROM pipeline.publishing_finalizations_v1 f WHERE f.delivery_key=d.delivery_key)
             AND NOT EXISTS (SELECT 1 FROM pipeline.publishing_rollback_receipts_v1 r WHERE r.delivery_key=d.delivery_key))
            OR EXISTS (SELECT 1 FROM pipeline.publishing_rollback_attempts_v1 ra
                WHERE ra.delivery_key=d.delivery_key AND NOT EXISTS (
                    SELECT 1 FROM pipeline.publishing_rollback_receipts_v1 rr WHERE rr.delivery_key=d.delivery_key))))
    THEN RAISE EXCEPTION 'publishing delivery outcome unresolved' USING ERRCODE='AV001'; END IF;
    -- Pin the actual predecessor at reservation, never accept a caller's
    -- arbitrary historical release. The runtime also checks the live pointer.
    SELECT CASE WHEN rr.delivery_key IS NOT NULL THEN d.previous_delivery_key ELSE d.delivery_key END
        INTO v_previous FROM pipeline.publishing_delivery_attempts_v1 d
        LEFT JOIN pipeline.publishing_rollback_receipts_v1 rr ON rr.delivery_key=d.delivery_key
        WHERE d.origin=p_origin ORDER BY d.reserved_at DESC,d.delivery_key DESC LIMIT 1;
    v_key:=encode(public.digest('publishing-delivery-v1|'||a.admission_key,'sha256'),'hex');
    INSERT INTO pipeline.publishing_delivery_attempts_v1(
        delivery_key,admission_key,origin,publication_run_id,previous_delivery_key)
        VALUES(v_key,a.admission_key,p_origin,p_run,v_previous);
    RETURN QUERY SELECT v_key,TRUE;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.finalize_astro_publishing_release_v1(
    p_tenant TEXT,p_context TEXT,p_origin TEXT,p_delivery JSONB,p_verification JSONB,
    p_artifact_uri TEXT,p_links JSONB,p_run TEXT,p_events JSONB)
RETURNS TABLE(event_key TEXT,newly_finalized BOOLEAN)
LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE a pipeline.publishing_release_admissions_v1%ROWTYPE;
    prior pipeline.publishing_finalizations_v1%ROWTYPE;
    v_admission TEXT;v_delivery TEXT;v_selection JSONB;v_snapshot JSONB;v_approvals JSONB;
    v_page JSONB;v_event JSONB;v_link JSONB;v_plan JSONB;v_page_key TEXT;v_revision TEXT;v_scope TEXT;
    v_root_event TEXT;v_event_key TEXT;v_artifact TEXT;v_path TEXT;v_run UUID;
    v_before JSONB:='[]'::jsonb;v_after JSONB:='[]'::jsonb;v_index INTEGER:=0;v_retired BIGINT;
BEGIN
    v_admission:=pipeline.require_publishing_delivery_v1(p_tenant,p_context,p_origin,p_delivery);
    SELECT * INTO STRICT a FROM pipeline.publishing_release_admissions_v1
        WHERE admission_key=v_admission AND page_node_key IS NULL;
    v_delivery:=p_delivery->>'delivery_key';
    IF NOT EXISTS(SELECT 1 FROM pipeline.publishing_verification_receipts_v1 v
        WHERE v.delivery_key=v_delivery AND v.result_payload=p_verification
          AND v.result_payload->'observations'=a.expected_observations
          AND v.result_payload->'route_effects'=a.approved_payload->'route_effects')
       OR EXISTS(SELECT 1 FROM pipeline.publishing_rollback_attempts_v1 ra WHERE ra.delivery_key=v_delivery)
    THEN RAISE EXCEPTION 'Astro exact verification missing' USING ERRCODE='AV001'; END IF;
    v_root_event:='cms-published-'||v_delivery;
    SELECT * INTO prior FROM pipeline.publishing_finalizations_v1 f WHERE f.delivery_key=v_delivery;
    IF FOUND THEN
        IF prior.event_key IS DISTINCT FROM v_root_event
           OR prior.site_events_v1 IS DISTINCT FROM p_events
           OR prior.published_links_v1 IS DISTINCT FROM p_links
        THEN RAISE EXCEPTION 'Astro finalization replay differs' USING ERRCODE='AV003'; END IF;
        RETURN QUERY SELECT v_root_event,FALSE; RETURN;
    END IF;
    v_selection:=a.approved_payload->'selection';
    SELECT count(*) INTO v_retired FROM jsonb_array_elements(a.approved_payload->'route_plans') r
        WHERE r#>>'{plan,action,kind}'='retire';
    IF coalesce(btrim(p_artifact_uri),'')=''
       OR right(p_artifact_uri,length(p_delivery->>'release_key')+1) IS DISTINCT FROM '/'||(p_delivery->>'release_key')
       OR coalesce(btrim(p_run),'')=''
       OR jsonb_typeof(p_events) IS DISTINCT FROM 'array'
       OR jsonb_array_length(p_events) IS DISTINCT FROM (jsonb_array_length(v_selection->'pages')+v_retired)
       OR jsonb_typeof(p_links) IS DISTINCT FROM 'object'
       OR jsonb_typeof(p_links->'pages') IS DISTINCT FROM 'array'
       OR jsonb_array_length(p_links->'pages') IS DISTINCT FROM jsonb_array_length(v_selection->'pages')
       OR p_links->>'delivery_key' IS DISTINCT FROM v_delivery
       OR p_links->>'verification_key' IS DISTINCT FROM p_verification#>>'{release,verification_key}'
       OR p_links->>'candidate_hash' IS DISTINCT FROM a.candidate_hash
       OR p_links->>'origin' IS DISTINCT FROM p_origin
    THEN RAISE EXCEPTION 'Astro finalization exact metadata denied' USING ERRCODE='AV001'; END IF;

    -- Stabilize the same authored state and site-specific write owners
    -- used by delivery. Lock all affected pages in deterministic order.
    LOCK TABLE site.site_scopes,site.page_nodes,site.cms_pages,site.page_route_revisions_v1
        IN SHARE ROW EXCLUSIVE MODE;
    PERFORM pg_advisory_xact_lock_shared(hashtextextended('site-design|'||p_context,0));
    PERFORM pg_advisory_xact_lock_shared(hashtextextended('site-media-admission|'||p_context,0));
    v_snapshot:=pipeline.read_astro_snapshot_v1(p_tenant,
        v_selection#>>'{scope,site_key}',(v_selection->>'design_revision')::bigint,v_selection->'pages');
    IF encode(public.digest(v_snapshot::text,'sha256'),'hex') IS DISTINCT FROM a.approved_payload->>'snapshot_sha256'
    THEN RAISE EXCEPTION 'Astro finalization snapshot changed' USING ERRCODE='AV005'; END IF;
    v_approvals:=pipeline.read_astro_release_preflight_v1(p_tenant,
        v_selection#>>'{scope,site_key}',(v_selection->>'design_revision')::bigint,v_selection->'pages',v_snapshot);
    IF encode(public.digest(pipeline.astro_approval_identity_v1(v_approvals)::text,'sha256'),'hex') IS DISTINCT FROM a.approved_payload->>'approvals_sha256'
    THEN RAISE EXCEPTION 'Astro finalization approval changed' USING ERRCODE='AV005'; END IF;
    SELECT d.publication_run_id INTO STRICT v_run FROM pipeline.publishing_delivery_attempts_v1 d
        WHERE d.delivery_key=v_delivery;

    FOR v_page IN SELECT value FROM jsonb_array_elements(v_snapshot->'pages')
        ORDER BY (value#>>'{revision,page,page_key}') COLLATE "C"
    LOOP
        v_page_key:=v_page#>>'{revision,page,page_key}';
        v_revision:=v_page#>>'{revision,revision_id}';
        v_event:=p_events->v_index;
        v_event_key:=v_root_event||CASE WHEN v_index=0 THEN '' ELSE '-'||v_index::text END;
        v_artifact:='publishing-'||v_delivery||CASE WHEN v_index=0 THEN '' ELSE '-'||v_index::text END;
        SELECT value INTO STRICT v_link FROM jsonb_array_elements(p_links->'pages')
            WHERE value->>'page_node_key'=v_page_key AND value->>'revision_id'=v_revision;
        IF v_link->>'canonical_url_path' IS DISTINCT FROM
            (CASE WHEN v_page->>'url_path'='/' THEN '/' ELSE rtrim(v_page->>'url_path','/') END)
           OR v_event->>'page_key' IS DISTINCT FROM v_page_key
           OR v_event->>'revision_id' IS DISTINCT FROM v_revision
           OR v_event->>'event_key' IS DISTINCT FROM v_event_key
           OR coalesce(btrim(v_event->>'outbox_idempotency_key'),'')=''
           OR coalesce(v_event->>'outbox_payload_hash','') !~ '^[0-9a-f]{64}$'
        THEN RAISE EXCEPTION 'Astro finalization page identity differs' USING ERRCODE='AV001'; END IF;
        SELECT p.scope_signature INTO STRICT v_scope FROM site.cms_pages p
            JOIN site.site_scopes s USING(scope_signature)
            JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
            WHERE p.page_node_key=v_page_key AND 'site|'||s.site_key=p_context AND o.tenant_id=p_tenant;
        v_before:=v_before||jsonb_build_array(pipeline.lock_publishing_cms_state_v1(v_page_key,v_revision));
        SELECT value INTO v_plan FROM jsonb_array_elements(v_snapshot->'route_plans')
            WHERE value#>>'{page,page_key}'=v_page_key AND value#>>'{plan,action,kind}'='move';
        IF FOUND THEN
            IF NOT EXISTS(SELECT 1 FROM jsonb_array_elements(p_verification->'route_effects') e
                WHERE e->>'kind'='permanent_redirect'
                  AND rtrim(e->>'from_path','/')=rtrim(v_plan#>>'{plan,public_path}','/')
                  AND e->>'to_path'=v_link->>'canonical_url_path')
            THEN RAISE EXCEPTION 'Astro move HTTP proof missing' USING ERRCODE='AV001'; END IF;
            UPDATE site.cms_pages SET canonical_url_path=v_page->>'url_path',updated_at=clock_timestamp()
                WHERE page_node_key=v_page_key;
            UPDATE site.page_nodes SET canonical_url_path=v_page->>'url_path',
                canonical_slug=CASE WHEN v_page->>'url_path'='/' THEN 'home'
                    ELSE regexp_replace(rtrim(v_page->>'url_path','/'),'^.*/','') END,
                updated_at=clock_timestamp()
                WHERE page_node_key=v_page_key;
        END IF;
        INSERT INTO site.publish_artifacts(artifact_key,page_node_key,revision_id,
            artifact_type,artifact_uri,manifest_json,status)
        VALUES(v_artifact,v_page_key,v_revision,'static_manifest',p_artifact_uri,
            jsonb_build_object('native_delivery_key',v_delivery,'native_candidate_hash',a.candidate_hash,
                'native_manifest_hash',a.candidate_hash,'publication_run_id',v_run::text,'base_url',p_origin,
                'page_node_key',v_page_key,'revision_id',v_revision,'site_context',p_context)
                ||CASE WHEN v_index=0 THEN jsonb_build_object('published_release_links_v1',p_links)
                    ELSE '{}'::jsonb END,'ready');
        v_path:=CASE WHEN v_page->>'url_path'='/' THEN 'index.html'
            ELSE trim(both '/' FROM v_page->>'url_path')||'/index.html' END;
        INSERT INTO site.publish_artifact_entries(artifact_entry_key,artifact_key,relative_path,entry_type,status)
        SELECT 'publishing-entry-'||encode(public.digest(v_artifact||'|'||(item->>'relative_path'),'sha256'),'hex'),
            v_artifact,item->>'relative_path',
            CASE item->>'relative_path' WHEN 'sitemap.xml' THEN 'sitemap' WHEN 'robots.txt' THEN 'robots'
                ELSE CASE WHEN item->>'relative_path' LIKE '%.html' THEN 'page' ELSE 'asset' END END,'ready'
        FROM jsonb_array_elements(a.expected_observations) item
        WHERE v_index=0 OR item->>'relative_path'=v_path;
        UPDATE site.cms_page_revisions SET revision_status='published',updated_at=clock_timestamp()
            WHERE revision_id=v_revision AND page_node_key=v_page_key;
        UPDATE site.cms_pages SET current_revision_id=v_revision,current_status='published',
            published_at=COALESCE(published_at,clock_timestamp()),updated_at=clock_timestamp()
            WHERE page_node_key=v_page_key;
        UPDATE site.page_nodes SET lifecycle_state='published',updated_at=clock_timestamp()
            WHERE page_node_key=v_page_key;
        INSERT INTO site.cms_publish_events(event_key,event_type,page_node_key,scope_signature,
            revision_id,actor_role,causal_step,payload_version,event_payload)
        VALUES(v_event_key,'seo_page_published',v_page_key,v_scope,v_revision,
            'seo_system','publishing.release.verify_astro','seo_cms_event@1',
            jsonb_build_object('verdict','published','delivery_key',v_delivery,
                'verification_key',p_verification#>>'{release,verification_key}'));
        v_after:=v_after||jsonb_build_array(pipeline.lock_publishing_cms_state_v1(v_page_key,v_revision));
        v_index:=v_index+1;
    END LOOP;
    -- A retired page has no HTML in this release. Its original published
    -- revision and stable node remain in the canonical history, now deprecated.
    FOR v_plan IN SELECT value FROM jsonb_array_elements(v_snapshot->'route_plans')
        WHERE value#>>'{plan,action,kind}'='retire'
        ORDER BY (value#>>'{page,page_key}') COLLATE "C"
    LOOP
        v_page_key:=v_plan#>>'{page,page_key}';
        v_revision:=v_plan#>>'{plan,content_revision}';
        v_event:=p_events->v_index;
        v_event_key:=v_root_event||'-'||v_index::text;
        IF v_event->>'page_key' IS DISTINCT FROM v_page_key
           OR v_event->>'revision_id' IS DISTINCT FROM v_revision
           OR v_event->>'event_key' IS DISTINCT FROM v_event_key
           OR coalesce(btrim(v_event->>'outbox_idempotency_key'),'')=''
           OR coalesce(v_event->>'outbox_payload_hash','') !~ '^[0-9a-f]{64}$'
           OR NOT EXISTS(SELECT 1 FROM jsonb_array_elements(p_verification->'route_effects') e
                WHERE e->>'kind'='gone'
                  AND rtrim(e->>'path','/')=rtrim(v_plan#>>'{plan,public_path}','/'))
        THEN RAISE EXCEPTION 'Astro retirement identity or HTTP proof missing' USING ERRCODE='AV001'; END IF;
        SELECT p.scope_signature INTO STRICT v_scope FROM site.cms_pages p
            JOIN site.site_scopes s USING(scope_signature)
            JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
            WHERE p.page_node_key=v_page_key AND 'site|'||s.site_key=p_context AND o.tenant_id=p_tenant;
        v_before:=v_before||jsonb_build_array(pipeline.lock_publishing_cms_state_v1(v_page_key,v_revision));
        UPDATE site.cms_page_revisions SET revision_status='deprecated',updated_at=clock_timestamp()
            WHERE revision_id=v_revision AND page_node_key=v_page_key;
        UPDATE site.cms_pages SET current_status='deprecated',deprecated_at=clock_timestamp(),updated_at=clock_timestamp()
            WHERE page_node_key=v_page_key;
        UPDATE site.page_nodes SET lifecycle_state='deprecated',updated_at=clock_timestamp()
            WHERE page_node_key=v_page_key;
        INSERT INTO site.cms_publish_events(event_key,event_type,page_node_key,scope_signature,
            revision_id,actor_role,causal_step,payload_version,event_payload)
        VALUES(v_event_key,'seo_page_deprecated',v_page_key,v_scope,v_revision,
            'seo_system','publishing.release.verify_astro','seo_cms_event@1',
            jsonb_build_object('verdict','deprecated','delivery_key',v_delivery,
                'verification_key',p_verification#>>'{release,verification_key}'));
        v_after:=v_after||jsonb_build_array(pipeline.lock_publishing_cms_state_v1(v_page_key,v_revision));
        v_index:=v_index+1;
    END LOOP;
    IF v_index<>jsonb_array_length(p_events)
    THEN RAISE EXCEPTION 'Astro finalization incomplete' USING ERRCODE='AV001'; END IF;
    -- The existing BEFORE INSERT graph evidence trigger corroborates every
    -- page and link against the newly published revisions and actual proof.
    INSERT INTO pipeline.publishing_finalizations_v1(delivery_key,event_key,run_id,
        outbox_idempotency_key,outbox_payload_hash,cms_before,cms_after,site_events_v1)
    VALUES(v_delivery,v_root_event,p_run,p_events->0->>'outbox_idempotency_key',
        p_events->0->>'outbox_payload_hash',v_before,v_after,p_events);
    RETURN QUERY SELECT v_root_event,TRUE;
END;
$$;

COMMIT;
