-- Finalize the whole verified Astro site in the existing publication ledger.
-- No new release table, external effect or alternate CMS writer.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE pipeline.publishing_finalizations_v1
    ADD COLUMN site_events_v1 JSONB CHECK(
        site_events_v1 IS NULL OR jsonb_typeof(site_events_v1)='array');

-- The existing single-page deferred guard continues to check the first
-- event. The site guard additionally requires the entire exact event set.
CREATE FUNCTION pipeline.assert_astro_site_outbox_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_selection JSONB;v_site TEXT;v_event JSONB;v_plans JSONB;
    v_retired BIGINT;v_type TEXT;v_count BIGINT;
BEGIN
    SELECT a.approved_payload->'selection',a.context_key,a.approved_payload->'route_plans'
      INTO v_selection,v_site,v_plans
      FROM pipeline.publishing_delivery_attempts_v1 d
      JOIN pipeline.publishing_release_admissions_v1 a USING(admission_key)
      WHERE d.delivery_key=NEW.delivery_key AND a.page_node_key IS NULL;
    IF NOT FOUND THEN
        IF NEW.site_events_v1 IS NOT NULL
        THEN RAISE EXCEPTION 'page release cannot carry site events' USING ERRCODE='AV001'; END IF;
        RETURN NULL;
    END IF;
    SELECT count(*) INTO v_retired FROM jsonb_array_elements(v_plans) r
        WHERE r#>>'{plan,action,kind}'='retire';
    v_count:=jsonb_array_length(v_selection->'pages')+v_retired;
    IF jsonb_typeof(NEW.site_events_v1) IS DISTINCT FROM 'array'
       OR jsonb_array_length(NEW.site_events_v1) IS DISTINCT FROM v_count
       OR NEW.site_events_v1->0->>'event_key' IS DISTINCT FROM NEW.event_key
       OR (SELECT count(DISTINCT e->>'page_key') FROM jsonb_array_elements(NEW.site_events_v1) e)
          <>v_count
       OR (SELECT count(DISTINCT e->>'outbox_idempotency_key') FROM jsonb_array_elements(NEW.site_events_v1) e)
          <>v_count
    THEN RAISE EXCEPTION 'Astro finalization event coverage differs' USING ERRCODE='AV001'; END IF;
    FOR v_event IN SELECT value FROM jsonb_array_elements(NEW.site_events_v1) LOOP
        IF EXISTS(SELECT 1 FROM jsonb_array_elements(v_selection->'pages') p
                WHERE p->>'page_key'=v_event->>'page_key' AND p->>'revision_id'=v_event->>'revision_id')
        THEN v_type:='seo_page_published';
        ELSIF EXISTS(SELECT 1 FROM jsonb_array_elements(v_plans) r
            WHERE r#>>'{plan,action,kind}'='retire'
              AND r#>>'{page,page_key}'=v_event->>'page_key'
              AND r#>>'{plan,content_revision}'=v_event->>'revision_id')
        THEN v_type:='seo_page_deprecated';
        ELSE RAISE EXCEPTION 'Astro finalization event not admitted' USING ERRCODE='AV001'; END IF;
        IF NOT EXISTS(
               SELECT 1 FROM site.cms_publish_events e
               JOIN site.site_scopes s ON s.scope_signature=e.scope_signature
               JOIN system.sync_outbox o ON o.aggregate_key=e.page_node_key
               WHERE e.event_key=v_event->>'event_key'
                 AND e.page_node_key=v_event->>'page_key'
                 AND e.revision_id=v_event->>'revision_id'
                 AND 'site|'||s.site_key=v_site
                 AND e.event_type=v_type
                 AND e.event_payload->>'delivery_key'=NEW.delivery_key
                 AND o.aggregate_type='cms_page' AND o.target_system='cms'
                 AND o.event_type=e.event_type
                 AND o.payload_type='alegria.outbox.seo_cms_event.v1'
                 AND o.idempotency_key=v_event->>'outbox_idempotency_key'
                 AND o.payload_hash=v_event->>'outbox_payload_hash'
                 AND octet_length(o.payload_bytes)>0 AND o.run_id=NEW.run_id)
        THEN RAISE EXCEPTION 'Astro canonical page outbox missing' USING ERRCODE='AV001'; END IF;
    END LOOP;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.assert_astro_site_outbox_v1() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER astro_finalization_requires_all_outbox
    AFTER INSERT ON pipeline.publishing_finalizations_v1
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
    EXECUTE FUNCTION pipeline.assert_astro_site_outbox_v1();

-- Private SQL transaction core. The trusted runtime must hold the existing
-- filesystem lock, corroborate the immutable release/journal and independently
-- read its public HTTPS bytes. This function never initiates delivery.
-- Page event and artifact identities are deterministic by sorted page key.
CREATE FUNCTION pipeline.finalize_astro_publishing_release_v1(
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
    IF encode(public.digest(v_approvals::text,'sha256'),'hex') IS DISTINCT FROM a.approved_payload->>'approvals_sha256'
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
REVOKE ALL ON FUNCTION pipeline.finalize_astro_publishing_release_v1(
    TEXT,TEXT,TEXT,JSONB,JSONB,TEXT,JSONB,TEXT,JSONB) FROM PUBLIC;

COMMIT;
