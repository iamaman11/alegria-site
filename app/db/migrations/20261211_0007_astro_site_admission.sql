-- Extend the existing immutable admission and origin reservation to a site release.
-- No additional publication ledger, transport or automatic external effect.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE pipeline.publishing_release_admissions_v1
    DROP CONSTRAINT publishing_release_admissions_v1_context_key_fkey,
    ADD FOREIGN KEY(context_key) REFERENCES pipeline.tenant_context_ownership(context_key),
    ALTER COLUMN scope_signature DROP NOT NULL,
    ALTER COLUMN page_node_key DROP NOT NULL,
    ALTER COLUMN revision_id DROP NOT NULL,
    ALTER COLUMN materialization_key DROP NOT NULL,
    ADD CONSTRAINT publishing_admission_release_shape CHECK(
        (scope_signature IS NOT NULL AND page_node_key IS NOT NULL
            AND revision_id IS NOT NULL AND materialization_key IS NOT NULL)
        OR (scope_signature IS NULL AND page_node_key IS NULL AND revision_id IS NULL
            AND materialization_key IS NULL AND context_key LIKE 'site|%'
            AND approved_payload ? 'selection'));

CREATE FUNCTION pipeline.record_astro_publishing_admission_v1(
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
    IF v_current IS DISTINCT FROM p_approvals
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
        'approvals_sha256',encode(public.digest(v_current::text,'sha256'),'hex'));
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
REVOKE ALL ON FUNCTION pipeline.record_astro_publishing_admission_v1(
    TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,JSONB,JSONB,JSONB,JSONB,JSONB,TEXT,JSONB) FROM PUBLIC;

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
    IF a.page_node_key IS NULL THEN
        PERFORM pg_advisory_xact_lock(hashtextextended('publishing-site|'||p_context,0));
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('publishing-origin|'||p_origin,0));
    IF a.page_node_key IS NULL THEN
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
        IF encode(public.digest(v_selected::text,'sha256'),'hex')
            IS DISTINCT FROM a.approved_payload->>'approvals_sha256'
        THEN RAISE EXCEPTION 'Astro approval no longer current' USING ERRCODE='AV005'; END IF;
    ELSE
        v_selected:=pipeline.select_cms_approved_revision_v1(
            p_tenant,p_context,a.approved_payload->'revision',a.approved_payload->'decision');
        IF v_selected IS DISTINCT FROM a.approved_payload
        THEN RAISE EXCEPTION 'publishing approval no longer current' USING ERRCODE='AV001'; END IF;
    END IF;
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

-- The single existing proof journal accepts either a page or a site release.
-- A trusted runtime must compare every real HTTPS byte before calling it.
CREATE OR REPLACE FUNCTION pipeline.record_publishing_verification_v1(
    p_tenant TEXT,p_context TEXT,p_origin TEXT,p_delivery JSONB,p_observations JSONB)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    a pipeline.publishing_release_admissions_v1%ROWTYPE;
    v_admission TEXT;v_delivery TEXT;v_key TEXT;v_at TIMESTAMPTZ;v_result JSONB;
    v_files JSONB;v_routes JSONB;
BEGIN
    v_admission:=pipeline.require_publishing_delivery_v1(p_tenant,p_context,p_origin,p_delivery);
    IF EXISTS(SELECT 1 FROM pipeline.publishing_rollback_attempts_v1 ra WHERE ra.delivery_key=p_delivery->>'delivery_key')
    THEN RAISE EXCEPTION 'publishing rollback already reserved' USING ERRCODE='AV001'; END IF;
    SELECT * INTO STRICT a FROM pipeline.publishing_release_admissions_v1
        WHERE admission_key=v_admission;
    IF a.page_node_key IS NULL THEN
        IF jsonb_typeof(p_observations) IS DISTINCT FROM 'object'
           OR p_observations IS DISTINCT FROM jsonb_build_object(
               'observations',p_observations->'observations','route_effects',p_observations->'route_effects')
           OR jsonb_typeof(p_observations->'route_effects') IS DISTINCT FROM 'array'
           OR p_observations->'route_effects' IS DISTINCT FROM a.approved_payload->'route_effects'
        THEN RAISE EXCEPTION 'Astro observed route effects differ from admission' USING ERRCODE='AV001'; END IF;
        v_files:=p_observations->'observations';
        v_routes:=p_observations->'route_effects';
    ELSE
        v_files:=p_observations;
    END IF;
    IF v_files IS DISTINCT FROM a.expected_observations
    THEN RAISE EXCEPTION 'publishing observed files differ from admission' USING ERRCODE='AV001'; END IF;
    v_delivery:=p_delivery->>'delivery_key';
    SELECT r.result_payload INTO v_result FROM pipeline.publishing_verification_receipts_v1 r
        WHERE r.delivery_key=v_delivery;
    IF FOUND THEN RETURN v_result; END IF;
    v_at:=clock_timestamp();
    v_key:=encode(public.digest('publishing-verification-v1|'||v_delivery,'sha256'),'hex');
    IF a.page_node_key IS NULL THEN
        v_result:=jsonb_build_object('delivery_key',v_delivery,
            'release',jsonb_build_object('release_key',p_delivery->>'release_key',
                'site_context',a.context_key,'admission_key',a.admission_key,
                'candidate_hash',a.candidate_hash,'verification_key',v_key,
                'verified_at',to_char(v_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')),
            'observations',v_files,'route_effects',v_routes);
    ELSE
        v_result:=jsonb_build_object('delivery_key',v_delivery,
            'release',jsonb_build_object('release_key',p_delivery->>'release_key',
                'scope_signature',a.scope_signature,'revision',a.result_payload->'revision',
                'candidate_hash',a.candidate_hash,'verification_key',v_key,
                'verified_at',to_char(v_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')),
            'observations',p_observations);
    END IF;
    INSERT INTO pipeline.publishing_verification_receipts_v1(
        delivery_key,verification_key,result_payload,verified_at)
    VALUES(v_delivery,v_key,v_result,v_at);
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_publishing_verification_v1(TEXT,TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;

COMMIT;
