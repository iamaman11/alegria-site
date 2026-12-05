-- Native Publishing private transaction primitives. These records are not
-- operator grants and do not install routes. The restricted Temporal owner
-- must independently attest exact Start/History before invoking the core.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.publishing_release_admissions_v1 (
    admission_key TEXT PRIMARY KEY CHECK(admission_key ~ '^[0-9a-f]{64}$'),
    tenant_id TEXT NOT NULL,
    context_key TEXT NOT NULL REFERENCES kb.visa_contexts(context_key),
    scope_signature TEXT NOT NULL REFERENCES site.site_scopes(scope_signature),
    page_node_key TEXT NOT NULL REFERENCES site.page_nodes(page_node_key),
    revision_id TEXT NOT NULL REFERENCES site.cms_page_revisions(revision_id),
    origin TEXT NOT NULL CHECK(octet_length(origin) BETWEEN 1 AND 512),
    candidate_hash TEXT NOT NULL CHECK(candidate_hash ~ '^[0-9a-f]{64}$'),
    materialization_key TEXT NOT NULL CHECK(materialization_key='candidate-'||candidate_hash),
    approved_payload JSONB NOT NULL CHECK(jsonb_typeof(approved_payload)='object'),
    expected_observations JSONB NOT NULL CHECK(
        jsonb_typeof(expected_observations)='array'
        AND jsonb_array_length(expected_observations) BETWEEN 1 AND 1024
        AND octet_length(expected_observations::text)<=524288),
    result_payload JSONB NOT NULL CHECK(jsonb_typeof(result_payload)='object'),
    checked_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    recorded_by NAME NOT NULL DEFAULT session_user,
    UNIQUE(tenant_id,context_key,candidate_hash),
    CHECK(octet_length(approved_payload::text)<=524288),
    CHECK(octet_length(result_payload::text)<=16384)
);
ALTER TABLE pipeline.publishing_release_admissions_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.publishing_release_admissions_v1 FROM PUBLIC;

CREATE FUNCTION pipeline.guard_publishing_admission_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'publishing admission is immutable' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_publishing_admission_v1() FROM PUBLIC;
CREATE TRIGGER publishing_admission_immutable BEFORE UPDATE OR DELETE
    ON pipeline.publishing_release_admissions_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE TRIGGER publishing_admission_no_truncate BEFORE TRUNCATE
    ON pipeline.publishing_release_admissions_v1 FOR EACH STATEMENT
    EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();

-- Only the private transaction core may call this, after the actual immutable
-- storage and canonical re-render/preview checks in the SAME transaction.
-- The exact CMS decision is independently checked again here. A replay of
-- an old successful check cannot turn a revoked approval into permission.
CREATE FUNCTION pipeline.record_publishing_admission_v1(
    p_tenant TEXT,p_context TEXT,p_scope TEXT,p_origin TEXT,
    p_candidate_hash TEXT,p_materialization_key TEXT,p_approved JSONB,p_expected JSONB)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    v_selected JSONB;v_identity JSONB;v_decision TEXT;v_scope TEXT;
    v_key TEXT;v_at TIMESTAMPTZ;v_result JSONB;
    prior pipeline.publishing_release_admissions_v1%ROWTYPE;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR p_tenant IS NULL OR btrim(p_tenant)=''
       OR p_context IS NULL OR btrim(p_context)=''
       OR p_scope IS NULL OR btrim(p_scope)=''
       OR p_origin IS NULL OR p_origin !~ '^https://[a-zA-Z0-9.-]+$'
       OR p_candidate_hash IS NULL OR p_candidate_hash !~ '^[0-9a-f]{64}$'
       OR p_materialization_key IS DISTINCT FROM 'candidate-'||p_candidate_hash
       OR p_approved IS NULL OR jsonb_typeof(p_approved)<>'object'
       OR octet_length(p_approved::text)>524288
       OR p_expected IS NULL OR jsonb_typeof(p_expected)<>'array'
       OR jsonb_array_length(p_expected) NOT BETWEEN 1 AND 1024
       OR octet_length(p_expected::text)>524288
    THEN RAISE EXCEPTION 'publishing admission input denied' USING ERRCODE='AV001'; END IF;
    v_selected:=pipeline.select_cms_approved_revision_v1(
        p_tenant,p_context,p_approved->'revision',p_approved->'decision');
    IF v_selected IS DISTINCT FROM p_approved
    THEN RAISE EXCEPTION 'publishing approval differs' USING ERRCODE='AV001'; END IF;
    v_identity:=v_selected #> '{decision,checked,request,candidate}';
    v_decision:=v_selected #>> '{decision,decision_key}';
    SELECT p.scope_signature INTO v_scope
        FROM site.cms_pages p
        JOIN site.site_scopes s ON s.scope_signature=p.scope_signature
        JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
        WHERE p.page_node_key=v_identity->>'page_node_key'
          AND s.context_key=p_context AND o.tenant_id=p_tenant
        FOR SHARE OF p,s,o;
    IF NOT FOUND OR v_scope IS DISTINCT FROM p_scope
    THEN RAISE EXCEPTION 'publishing scope denied' USING ERRCODE='AV001'; END IF;
    v_key:=encode(public.digest(jsonb_build_array(
        'publishing-admission-v1',p_tenant,p_context,p_candidate_hash)::text,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('publishing-admission|'||v_key,0));
    SELECT * INTO prior FROM pipeline.publishing_release_admissions_v1
        WHERE admission_key=v_key;
    IF FOUND THEN
        IF prior.tenant_id IS DISTINCT FROM p_tenant
           OR prior.context_key IS DISTINCT FROM p_context
           OR prior.scope_signature IS DISTINCT FROM p_scope
           OR prior.origin IS DISTINCT FROM p_origin
           OR prior.candidate_hash IS DISTINCT FROM p_candidate_hash
           OR prior.materialization_key IS DISTINCT FROM p_materialization_key
           OR prior.approved_payload IS DISTINCT FROM p_approved
           OR prior.expected_observations IS DISTINCT FROM p_expected
        THEN RAISE EXCEPTION 'publishing admission replay mismatch' USING ERRCODE='AV001'; END IF;
        RETURN prior.result_payload;
    END IF;
    v_at:=clock_timestamp();
    v_result:=jsonb_build_object('admission_key',v_key,'revision',v_identity,
        'decision_key',v_decision,'scope_signature',p_scope,
        'candidate_hash',p_candidate_hash,'materialization_key',p_materialization_key,
        'checked_at',to_char(v_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'));
    INSERT INTO pipeline.publishing_release_admissions_v1(
        admission_key,tenant_id,context_key,scope_signature,page_node_key,revision_id,
        origin,candidate_hash,materialization_key,approved_payload,expected_observations,result_payload,checked_at)
    VALUES(v_key,p_tenant,p_context,p_scope,v_identity->>'page_node_key',
        v_identity->>'revision_id',p_origin,p_candidate_hash,p_materialization_key,
        p_approved,p_expected,v_result,v_at);
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_publishing_admission_v1(
    TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;

-- Durable reservation preceding any external effect. The reservation MUST
-- commit before an upload. A duplicate reservation never permits a new
-- upload; unresolved outcomes require independent reconciliation. The future
-- runtime also has to hold the existing site-wide publication lock across IO.
CREATE TABLE pipeline.publishing_delivery_attempts_v1 (
    delivery_key TEXT PRIMARY KEY CHECK(delivery_key ~ '^[0-9a-f]{64}$'),
    admission_key TEXT NOT NULL UNIQUE
        REFERENCES pipeline.publishing_release_admissions_v1(admission_key),
    origin TEXT NOT NULL,
    publication_run_id UUID NOT NULL,
    previous_delivery_key TEXT REFERENCES pipeline.publishing_delivery_attempts_v1(delivery_key),
    reserved_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    recorded_by NAME NOT NULL DEFAULT session_user
);
ALTER TABLE pipeline.publishing_delivery_attempts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.publishing_delivery_attempts_v1 FROM PUBLIC;
CREATE TRIGGER publishing_attempt_immutable BEFORE UPDATE OR DELETE
    ON pipeline.publishing_delivery_attempts_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE TRIGGER publishing_attempt_no_truncate BEFORE TRUNCATE
    ON pipeline.publishing_delivery_attempts_v1 FOR EACH STATEMENT
    EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();

-- An unresolved reservation prevents further delivery at that origin.
-- Only a committed canonical finalization closes it.
CREATE INDEX publishing_delivery_origin_v1
    ON pipeline.publishing_delivery_attempts_v1(origin);

CREATE FUNCTION pipeline.reserve_publishing_delivery_v1(
    p_tenant TEXT,p_context TEXT,p_origin TEXT,p_admission JSONB,p_run UUID)
RETURNS TABLE(delivery_key TEXT,newly_reserved BOOLEAN)
LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    a pipeline.publishing_release_admissions_v1%ROWTYPE;
    v_key TEXT;v_existing TEXT;v_selected JSONB;v_previous TEXT;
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
    PERFORM pg_advisory_xact_lock(hashtextextended('publishing-origin|'||p_origin,0));
    v_selected:=pipeline.select_cms_approved_revision_v1(
        p_tenant,p_context,a.approved_payload->'revision',a.approved_payload->'decision');
    IF v_selected IS DISTINCT FROM a.approved_payload
    THEN RAISE EXCEPTION 'publishing approval no longer current' USING ERRCODE='AV001'; END IF;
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
REVOKE ALL ON FUNCTION pipeline.reserve_publishing_delivery_v1(TEXT,TEXT,TEXT,JSONB,UUID) FROM PUBLIC;
-- Append-only outcomes, distinct from an upload reservation and from the
-- canonical CMS publication transaction. No generic mutation or LOGIN grant.
CREATE TABLE pipeline.publishing_delivery_receipts_v1 (
    delivery_key TEXT PRIMARY KEY
        REFERENCES pipeline.publishing_delivery_attempts_v1(delivery_key),
    release_key TEXT NOT NULL UNIQUE,
    result_payload JSONB NOT NULL CHECK(jsonb_typeof(result_payload)='object'),
    activated_at TIMESTAMPTZ NOT NULL,
    recorded_by NAME NOT NULL DEFAULT session_user,
    CHECK(octet_length(result_payload::text)<=32768)
);
ALTER TABLE pipeline.publishing_delivery_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.publishing_delivery_receipts_v1 FROM PUBLIC;
CREATE TRIGGER publishing_delivery_receipt_immutable BEFORE UPDATE OR DELETE
    ON pipeline.publishing_delivery_receipts_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE TRIGGER publishing_delivery_receipt_no_truncate BEFORE TRUNCATE
    ON pipeline.publishing_delivery_receipts_v1 FOR EACH STATEMENT
    EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();

CREATE TABLE pipeline.publishing_verification_receipts_v1 (
    delivery_key TEXT PRIMARY KEY
        REFERENCES pipeline.publishing_delivery_receipts_v1(delivery_key),
    verification_key TEXT NOT NULL UNIQUE CHECK(verification_key ~ '^[0-9a-f]{64}$'),
    result_payload JSONB NOT NULL CHECK(jsonb_typeof(result_payload)='object'),
    verified_at TIMESTAMPTZ NOT NULL,
    recorded_by NAME NOT NULL DEFAULT session_user,
    CHECK(octet_length(result_payload::text)<=524288)
);
ALTER TABLE pipeline.publishing_verification_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.publishing_verification_receipts_v1 FROM PUBLIC;
CREATE TRIGGER publishing_verification_immutable BEFORE UPDATE OR DELETE
    ON pipeline.publishing_verification_receipts_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE TRIGGER publishing_verification_no_truncate BEFORE TRUNCATE
    ON pipeline.publishing_verification_receipts_v1 FOR EACH STATEMENT
    EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();

-- Private completion core, called ONLY after the authenticated runtime
-- has established the actual activation effect. A reservation by itself
-- is not proof; neither this function nor its SQL test installs an effect
-- capability. The original reservation cannot authorize another upload.
CREATE FUNCTION pipeline.record_publishing_delivery_v1(
    p_tenant TEXT,p_context TEXT,p_origin TEXT,p_delivery TEXT,p_admission JSONB)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    a pipeline.publishing_release_admissions_v1%ROWTYPE;
    v_result JSONB;v_at TIMESTAMPTZ;v_release TEXT;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR p_origin IS NULL OR p_delivery IS NULL OR p_delivery !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'publishing delivery completion denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('publishing-origin|'||p_origin,0));
    SELECT ad.* INTO a FROM pipeline.publishing_delivery_attempts_v1 d
        JOIN pipeline.publishing_release_admissions_v1 ad ON ad.admission_key=d.admission_key
        WHERE d.delivery_key=p_delivery AND d.origin=p_origin;
    IF NOT FOUND OR a.tenant_id IS DISTINCT FROM p_tenant
       OR a.context_key IS DISTINCT FROM p_context OR a.origin IS DISTINCT FROM p_origin
       OR a.result_payload IS DISTINCT FROM p_admission
    THEN RAISE EXCEPTION 'publishing delivery reservation differs' USING ERRCODE='AV001'; END IF;
    SELECT r.result_payload INTO v_result FROM pipeline.publishing_delivery_receipts_v1 r
        WHERE r.delivery_key=p_delivery;
    IF FOUND THEN RETURN v_result; END IF;
    v_at:=clock_timestamp();
    v_release:='release-'||p_delivery||'-published';
    v_result:=jsonb_build_object('delivery_key',p_delivery,'admission',a.result_payload,
        'release_key',v_release,
        'activated_at',to_char(v_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'));
    INSERT INTO pipeline.publishing_delivery_receipts_v1(
        delivery_key,release_key,result_payload,activated_at)
    VALUES(p_delivery,v_release,v_result,v_at);
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_publishing_delivery_v1(TEXT,TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;

-- Corroborate the exact stored delivery BEFORE making a network request.
-- The owner keeps this origin lock through observation and proof commit.
-- The existing site-wide publication lock must also be held by the runtime.
CREATE FUNCTION pipeline.require_publishing_delivery_v1(
    p_tenant TEXT,p_context TEXT,p_origin TEXT,p_delivery JSONB)
RETURNS TEXT LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_admission TEXT;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR p_origin IS NULL OR p_delivery IS NULL OR jsonb_typeof(p_delivery)<>'object'
    THEN RAISE EXCEPTION 'publishing delivery proof denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('publishing-origin|'||p_origin,0));
    SELECT a.admission_key INTO v_admission
        FROM pipeline.publishing_delivery_receipts_v1 r
        JOIN pipeline.publishing_delivery_attempts_v1 d ON d.delivery_key=r.delivery_key
        JOIN pipeline.publishing_release_admissions_v1 a ON a.admission_key=d.admission_key
        WHERE r.delivery_key=p_delivery->>'delivery_key'
          AND r.result_payload=p_delivery AND a.tenant_id=p_tenant
          AND a.context_key=p_context AND a.origin=p_origin AND d.origin=p_origin
          AND NOT EXISTS (
              SELECT 1 FROM pipeline.publishing_delivery_attempts_v1 newer
              WHERE newer.origin=d.origin AND
                  (newer.reserved_at,newer.delivery_key)>(d.reserved_at,d.delivery_key));
    IF NOT FOUND
    THEN RAISE EXCEPTION 'publishing delivery proof not current or absent' USING ERRCODE='AV001'; END IF;
    RETURN v_admission;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_publishing_delivery_v1(TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;

-- Only the runtime that actually compared public bytes may call this core.
-- Equality to the admitted expected set is necessary, never sufficient
-- evidence of network IO at an untrusted SQL boundary.
CREATE FUNCTION pipeline.record_publishing_verification_v1(
    p_tenant TEXT,p_context TEXT,p_origin TEXT,p_delivery JSONB,p_observations JSONB)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    a pipeline.publishing_release_admissions_v1%ROWTYPE;
    v_admission TEXT;v_delivery TEXT;v_key TEXT;v_at TIMESTAMPTZ;v_result JSONB;
BEGIN
    v_admission:=pipeline.require_publishing_delivery_v1(p_tenant,p_context,p_origin,p_delivery);
    IF EXISTS(SELECT 1 FROM pipeline.publishing_rollback_attempts_v1 ra WHERE ra.delivery_key=p_delivery->>'delivery_key')
    THEN RAISE EXCEPTION 'publishing rollback already reserved' USING ERRCODE='AV001'; END IF;
    SELECT * INTO STRICT a FROM pipeline.publishing_release_admissions_v1
        WHERE admission_key=v_admission;
    IF p_observations IS DISTINCT FROM a.expected_observations
    THEN RAISE EXCEPTION 'publishing observed files differ from admission' USING ERRCODE='AV001'; END IF;
    v_delivery:=p_delivery->>'delivery_key';
    SELECT r.result_payload INTO v_result FROM pipeline.publishing_verification_receipts_v1 r
        WHERE r.delivery_key=v_delivery;
    IF FOUND THEN RETURN v_result; END IF;
    v_at:=clock_timestamp();
    v_key:=encode(public.digest('publishing-verification-v1|'||v_delivery,'sha256'),'hex');
    v_result:=jsonb_build_object('delivery_key',v_delivery,
        'release',jsonb_build_object('release_key',p_delivery->>'release_key',
            'scope_signature',a.scope_signature,'revision',a.result_payload->'revision',
            'candidate_hash',a.candidate_hash,'verification_key',v_key,
            'verified_at',to_char(v_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')),
        'observations',p_observations);
    INSERT INTO pipeline.publishing_verification_receipts_v1(
        delivery_key,verification_key,result_payload,verified_at)
    VALUES(v_delivery,v_key,v_result,v_at);
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_publishing_verification_v1(TEXT,TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;
-- The finalization, canonical CMS state, event, artifact and Outbox belong
-- to ONE transaction. No grant to an application LOGIN is installed.
CREATE TABLE pipeline.publishing_finalizations_v1 (
    delivery_key TEXT PRIMARY KEY
        REFERENCES pipeline.publishing_verification_receipts_v1(delivery_key),
    event_key TEXT NOT NULL UNIQUE REFERENCES site.cms_publish_events(event_key),
    run_id TEXT NOT NULL CHECK(btrim(run_id)<>''),
    outbox_idempotency_key TEXT NOT NULL CHECK(btrim(outbox_idempotency_key)<>''),
    outbox_payload_hash TEXT NOT NULL CHECK(outbox_payload_hash ~ '^[0-9a-f]{64}$'),
    cms_before JSONB NOT NULL,
    cms_after JSONB NOT NULL,
    finalized_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
ALTER TABLE pipeline.publishing_finalizations_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.publishing_finalizations_v1 FROM PUBLIC;
CREATE TRIGGER publishing_finalization_immutable BEFORE UPDATE OR DELETE
    ON pipeline.publishing_finalizations_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE TRIGGER publishing_finalization_no_truncate BEFORE TRUNCATE
    ON pipeline.publishing_finalizations_v1 FOR EACH STATEMENT
    EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();

-- Private SQL transaction core. The trusted runtime must additionally hold
-- the site-wide lock, verify the live pointer and immutable release bytes,
-- perform independent HTTPS readback and attest the actual operation run.
CREATE FUNCTION pipeline.finalize_publishing_release_v1(
    p_tenant TEXT,p_context TEXT,p_origin TEXT,p_delivery JSONB,p_verification JSONB,
    p_artifact_uri TEXT,p_manifest JSONB,p_run TEXT,p_outbox_key TEXT,p_payload_hash TEXT)
RETURNS TABLE(event_key TEXT,newly_finalized BOOLEAN)
LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    a pipeline.publishing_release_admissions_v1%ROWTYPE;
    v_admission TEXT;v_delivery TEXT;v_key TEXT;v_selected JSONB;
    v_artifact TEXT;v_before JSONB;v_after JSONB;
BEGIN
    v_admission:=pipeline.require_publishing_delivery_v1(p_tenant,p_context,p_origin,p_delivery);
    SELECT * INTO STRICT a FROM pipeline.publishing_release_admissions_v1
        WHERE admission_key=v_admission;
    v_delivery:=p_delivery->>'delivery_key';
    IF EXISTS(SELECT 1 FROM pipeline.publishing_rollback_attempts_v1 ra WHERE ra.delivery_key=v_delivery)
    THEN RAISE EXCEPTION 'publishing rollback already reserved' USING ERRCODE='AV001'; END IF;
    IF NOT EXISTS(SELECT 1 FROM pipeline.publishing_verification_receipts_v1 v
        WHERE v.delivery_key=v_delivery AND v.result_payload=p_verification)
    THEN RAISE EXCEPTION 'publishing exact verification missing' USING ERRCODE='AV001'; END IF;
    SELECT f.event_key INTO v_key FROM pipeline.publishing_finalizations_v1 f
        WHERE f.delivery_key=v_delivery;
    IF FOUND THEN RETURN QUERY SELECT v_key,FALSE; RETURN; END IF;
    IF p_artifact_uri IS NULL OR btrim(p_artifact_uri)=''
       OR p_manifest IS NULL OR jsonb_typeof(p_manifest)<>'object'
       OR p_manifest->>'native_delivery_key' IS DISTINCT FROM v_delivery
       OR p_manifest->>'native_candidate_hash' IS DISTINCT FROM a.candidate_hash
       OR p_manifest->>'native_manifest_hash' IS NULL
       OR p_manifest->>'native_manifest_hash' !~ '^[0-9a-f]{64}$'
       OR p_manifest->>'publication_run_id' IS DISTINCT FROM (
           SELECT d.publication_run_id::text FROM pipeline.publishing_delivery_attempts_v1 d WHERE d.delivery_key=v_delivery)
       OR p_manifest->>'base_url' IS DISTINCT FROM a.origin
       OR p_manifest->>'page_node_key' IS DISTINCT FROM a.page_node_key
       OR p_manifest->>'revision_id' IS DISTINCT FROM a.revision_id
    THEN RAISE EXCEPTION 'publishing exact artifact metadata denied' USING ERRCODE='AV001'; END IF;
    v_selected:=pipeline.select_cms_approved_revision_v1(
        p_tenant,p_context,a.approved_payload->'revision',a.approved_payload->'decision');
    IF v_selected IS DISTINCT FROM a.approved_payload
    THEN RAISE EXCEPTION 'publishing current approval differs' USING ERRCODE='AV001'; END IF;
    v_before:=pipeline.lock_publishing_cms_state_v1(a.page_node_key,a.revision_id);
    v_key:='cms-published-'||v_delivery;
    v_artifact:='publishing-'||v_delivery;
    INSERT INTO site.publish_artifacts(artifact_key,page_node_key,revision_id,
        artifact_type,artifact_uri,manifest_json,status)
    VALUES(v_artifact,a.page_node_key,a.revision_id,'static_manifest',p_artifact_uri,p_manifest,'ready');
    INSERT INTO site.publish_artifact_entries(artifact_entry_key,artifact_key,relative_path,entry_type,status)
    SELECT 'publishing-entry-'||encode(public.digest(v_artifact||'|'||(item->>'relative_path'),'sha256'),'hex'),
        v_artifact,item->>'relative_path',
        CASE item->>'relative_path' WHEN 'sitemap.xml' THEN 'sitemap'
            WHEN 'robots.txt' THEN 'robots' ELSE 'page' END,'ready'
    FROM jsonb_array_elements(a.expected_observations) item;
    UPDATE site.cms_page_revisions SET revision_status='published',updated_at=clock_timestamp()
        WHERE revision_id=a.revision_id AND page_node_key=a.page_node_key;
    UPDATE site.cms_pages SET
        rollback_revision_id=CASE WHEN current_status='published'
            AND current_revision_id IS DISTINCT FROM a.revision_id
            THEN current_revision_id ELSE rollback_revision_id END,
        current_revision_id=a.revision_id,current_status='published',
        published_at=COALESCE(published_at,clock_timestamp()),updated_at=clock_timestamp()
        WHERE page_node_key=a.page_node_key;
    UPDATE site.page_nodes SET lifecycle_state='published',updated_at=clock_timestamp()
        WHERE page_node_key=a.page_node_key;
    INSERT INTO site.cms_publish_events(event_key,event_type,page_node_key,scope_signature,
        revision_id,actor_role,causal_step,payload_version,event_payload)
    VALUES(v_key,'seo_page_published',a.page_node_key,a.scope_signature,a.revision_id,
        'seo_system','publishing.release.verify','seo_cms_event@1',
        jsonb_build_object('verdict','published','delivery_key',v_delivery,
            'verification_key',p_verification #>> '{release,verification_key}'));
    v_after:=pipeline.lock_publishing_cms_state_v1(a.page_node_key,a.revision_id);
    INSERT INTO pipeline.publishing_finalizations_v1(delivery_key,event_key,run_id,
        outbox_idempotency_key,outbox_payload_hash,cms_before,cms_after)
    VALUES(v_delivery,v_key,p_run,p_outbox_key,p_payload_hash,v_before,v_after);
    RETURN QUERY SELECT v_key,TRUE;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.finalize_publishing_release_v1(
    TEXT,TEXT,TEXT,JSONB,JSONB,TEXT,JSONB,TEXT,TEXT,TEXT) FROM PUBLIC;

-- Prevent an accidental partial canonical commit without the existing
-- protobuf CMS Outbox row, with the exact identity computed by its owner.
CREATE FUNCTION pipeline.assert_publishing_outbox_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF NOT EXISTS(
        SELECT 1 FROM site.cms_publish_events e
        JOIN system.sync_outbox o ON o.aggregate_key=e.page_node_key
        WHERE e.event_key=NEW.event_key AND o.aggregate_type='cms_page'
          AND o.target_system='cms' AND o.event_type=e.event_type
          AND o.payload_type='alegria.outbox.seo_cms_event.v1'
          AND o.idempotency_key=NEW.outbox_idempotency_key
          AND o.payload_hash=NEW.outbox_payload_hash AND octet_length(o.payload_bytes)>0
          AND o.run_id=NEW.run_id
    ) THEN RAISE EXCEPTION 'publishing canonical outbox missing' USING ERRCODE='AV001'; END IF;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.assert_publishing_outbox_v1() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER publishing_finalization_requires_outbox
    AFTER INSERT ON pipeline.publishing_finalizations_v1
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
    EXECUTE FUNCTION pipeline.assert_publishing_outbox_v1();
-- Read-only authority core for the explicit rollback operation. A previous
-- receipt must be the exact verified predecessor of this specific delivery,
-- not merely a valid historical release on the same origin. This function
-- grants no permission to upload and makes no CMS mutations.
CREATE FUNCTION pipeline.require_publishing_rollback_v1(
    p_tenant TEXT,p_context TEXT,p_origin TEXT,p_delivery JSONB,p_previous JSONB)
RETURNS TABLE(previous_page TEXT,previous_revision TEXT,previous_materialization TEXT,
    previous_run UUID,previous_manifest_hash TEXT)
LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    v_admission TEXT;v_current TEXT;v_previous TEXT;
BEGIN
    v_admission:=pipeline.require_publishing_delivery_v1(p_tenant,p_context,p_origin,p_delivery);
    v_current:=p_delivery->>'delivery_key';
    SELECT d.previous_delivery_key INTO v_previous
        FROM pipeline.publishing_delivery_attempts_v1 d WHERE d.delivery_key=v_current;
    IF v_previous IS NULL OR p_previous IS NULL OR jsonb_typeof(p_previous)<>'object'
       OR p_previous->>'delivery_key' IS DISTINCT FROM v_previous
    THEN RAISE EXCEPTION 'publishing verified predecessor required' USING ERRCODE='AV001'; END IF;
    RETURN QUERY
        SELECT a.page_node_key,a.revision_id,a.materialization_key,d.publication_run_id,
            pa.manifest_json->>'native_manifest_hash'
        FROM pipeline.publishing_delivery_attempts_v1 d
        JOIN pipeline.publishing_release_admissions_v1 a ON a.admission_key=d.admission_key
        JOIN pipeline.publishing_release_admissions_v1 current_admission
            ON current_admission.admission_key=v_admission
        JOIN pipeline.publishing_delivery_receipts_v1 receipt ON receipt.delivery_key=d.delivery_key
        JOIN pipeline.publishing_verification_receipts_v1 verification ON verification.delivery_key=d.delivery_key
        JOIN pipeline.publishing_finalizations_v1 finalization ON finalization.delivery_key=d.delivery_key
        JOIN site.publish_artifacts pa ON pa.artifact_key='publishing-'||d.delivery_key
            AND pa.revision_id=a.revision_id AND pa.page_node_key=a.page_node_key
        WHERE d.delivery_key=v_previous AND d.origin=p_origin AND a.origin=p_origin
          AND a.tenant_id=p_tenant AND a.context_key=p_context
          AND a.scope_signature=current_admission.scope_signature
          AND verification.result_payload=p_previous
          AND verification.result_payload->'observations'=a.expected_observations
          AND receipt.release_key=p_previous #>> '{release,release_key}'
          AND pa.manifest_json->>'native_delivery_key'=d.delivery_key
          AND pa.manifest_json->>'native_candidate_hash'=a.candidate_hash
          AND pa.manifest_json->>'publication_run_id'=d.publication_run_id::text
          AND pa.manifest_json->>'native_manifest_hash' ~ '^[0-9a-f]{64}$';
    IF NOT FOUND
    THEN RAISE EXCEPTION 'publishing exact predecessor proof missing' USING ERRCODE='AV001'; END IF;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_publishing_rollback_v1(TEXT,TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;
-- Shared snapshot of exactly the canonical CMS rows mutated by publication.
-- Compare full row contents (except update timestamps) before restoration.
CREATE FUNCTION pipeline.lock_publishing_cms_state_v1(p_page TEXT,p_revision TEXT)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_state JSONB;
BEGIN
    SELECT jsonb_build_object('page',to_jsonb(p)-'updated_at',
        'node',to_jsonb(n)-'updated_at','revision',to_jsonb(r)-'updated_at')
      INTO v_state FROM site.page_nodes n
      JOIN site.cms_pages p ON p.page_node_key=n.page_node_key
      JOIN site.cms_page_revisions r ON r.page_node_key=n.page_node_key
      WHERE n.page_node_key=p_page AND r.revision_id=p_revision
      FOR UPDATE OF n,p,r;
    IF NOT FOUND THEN RAISE EXCEPTION 'publishing CMS state missing' USING ERRCODE='AV001'; END IF;
    RETURN v_state;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.lock_publishing_cms_state_v1(TEXT,TEXT) FROM PUBLIC;

CREATE TABLE pipeline.publishing_rollback_attempts_v1 (
    delivery_key TEXT PRIMARY KEY REFERENCES pipeline.publishing_delivery_receipts_v1(delivery_key),
    previous_delivery_key TEXT NOT NULL REFERENCES pipeline.publishing_finalizations_v1(delivery_key),
    previous_payload JSONB NOT NULL,
    cms_at_reservation JSONB NOT NULL,
    rollback_key TEXT NOT NULL UNIQUE CHECK(rollback_key ~ '^[0-9a-f]{64}$'),
    reserved_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE pipeline.publishing_rollback_receipts_v1 (
    delivery_key TEXT PRIMARY KEY REFERENCES pipeline.publishing_rollback_attempts_v1(delivery_key),
    result_payload JSONB NOT NULL,
    event_key TEXT NOT NULL UNIQUE REFERENCES site.cms_publish_events(event_key),
    run_id TEXT NOT NULL CHECK(btrim(run_id)<>''),
    outbox_idempotency_key TEXT NOT NULL CHECK(btrim(outbox_idempotency_key)<>''),
    outbox_payload_hash TEXT NOT NULL CHECK(outbox_payload_hash ~ '^[0-9a-f]{64}$')
);
ALTER TABLE pipeline.publishing_rollback_attempts_v1 ENABLE ROW LEVEL SECURITY;
ALTER TABLE pipeline.publishing_rollback_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.publishing_rollback_attempts_v1,pipeline.publishing_rollback_receipts_v1 FROM PUBLIC;
CREATE TRIGGER publishing_rollback_attempt_immutable BEFORE UPDATE OR DELETE
    ON pipeline.publishing_rollback_attempts_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE TRIGGER publishing_rollback_attempt_no_truncate BEFORE TRUNCATE
    ON pipeline.publishing_rollback_attempts_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE TRIGGER publishing_rollback_receipt_immutable BEFORE UPDATE OR DELETE
    ON pipeline.publishing_rollback_receipts_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE TRIGGER publishing_rollback_receipt_no_truncate BEFORE TRUNCATE
    ON pipeline.publishing_rollback_receipts_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE CONSTRAINT TRIGGER publishing_rollback_requires_outbox
    AFTER INSERT ON pipeline.publishing_rollback_receipts_v1
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION pipeline.assert_publishing_outbox_v1();

-- A committed rollback reservation authorizes at most one external upload.
-- If the CMS has moved since publication, refuse before changing public bytes.
CREATE FUNCTION pipeline.reserve_publishing_rollback_v1(
    p_tenant TEXT,p_context TEXT,p_origin TEXT,p_delivery JSONB,p_previous JSONB)
RETURNS TABLE(rollback_key TEXT,newly_reserved BOOLEAN)
LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_delivery TEXT;v_previous TEXT;v_key TEXT;v_state JSONB;v_after JSONB;v_reserved JSONB;
BEGIN
    PERFORM * FROM pipeline.require_publishing_rollback_v1(p_tenant,p_context,p_origin,p_delivery,p_previous);
    v_delivery:=p_delivery->>'delivery_key';
    v_previous:=p_previous->>'delivery_key';
    SELECT ra.rollback_key,ra.cms_at_reservation INTO v_key,v_reserved
        FROM pipeline.publishing_rollback_attempts_v1 ra
        WHERE ra.delivery_key=v_delivery AND ra.previous_payload=p_previous;
    IF FOUND AND EXISTS(SELECT 1 FROM pipeline.publishing_rollback_receipts_v1 rr WHERE rr.delivery_key=v_delivery)
    THEN RETURN QUERY SELECT v_key,FALSE; RETURN; END IF;
    v_state:=pipeline.lock_publishing_cms_state_v1(
        p_delivery #>> '{admission,revision,page_node_key}',p_delivery #>> '{admission,revision,revision_id}');
    IF v_key IS NOT NULL THEN
        IF v_state IS DISTINCT FROM v_reserved
        THEN RAISE EXCEPTION 'publishing CMS changed since rollback reservation' USING ERRCODE='AV001'; END IF;
        RETURN QUERY SELECT v_key,FALSE; RETURN;
    END IF;
    SELECT f.cms_after INTO v_after FROM pipeline.publishing_finalizations_v1 f WHERE f.delivery_key=v_delivery;
    IF FOUND AND v_state IS DISTINCT FROM v_after
    THEN RAISE EXCEPTION 'publishing CMS changed since finalization' USING ERRCODE='AV001'; END IF;
    v_key:=encode(public.digest('publishing-rollback-v1|'||v_delivery||'|'||v_previous,'sha256'),'hex');
    INSERT INTO pipeline.publishing_rollback_attempts_v1(
        delivery_key,previous_delivery_key,previous_payload,cms_at_reservation,rollback_key)
    VALUES(v_delivery,v_previous,p_previous,v_state,v_key);
    RETURN QUERY SELECT v_key,TRUE;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.reserve_publishing_rollback_v1(TEXT,TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;

-- Private completion after actual exact predecessor HTTPS observation.
-- Restore only fields changed by the publication, never a later editor's work.
CREATE FUNCTION pipeline.record_publishing_rollback_v1(
    p_tenant TEXT,p_context TEXT,p_origin TEXT,p_delivery JSONB,p_previous JSONB,p_observations JSONB,
    p_run TEXT,p_outbox_key TEXT,p_payload_hash TEXT,p_verified_at TEXT)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    a pipeline.publishing_release_admissions_v1%ROWTYPE;
    f pipeline.publishing_finalizations_v1%ROWTYPE;
    v_delivery TEXT;v_key TEXT;v_event TEXT;v_result JSONB;v_state JSONB;v_reserved JSONB;
BEGIN
    PERFORM * FROM pipeline.require_publishing_rollback_v1(p_tenant,p_context,p_origin,p_delivery,p_previous);
    v_delivery:=p_delivery->>'delivery_key';
    IF p_observations IS DISTINCT FROM p_previous->'observations'
    THEN RAISE EXCEPTION 'publishing restored bytes differ' USING ERRCODE='AV001'; END IF;
    SELECT ra.rollback_key,ra.cms_at_reservation INTO v_key,v_reserved
        FROM pipeline.publishing_rollback_attempts_v1 ra
        WHERE ra.delivery_key=v_delivery AND ra.previous_payload=p_previous;
    IF NOT FOUND THEN RAISE EXCEPTION 'publishing rollback not reserved' USING ERRCODE='AV001'; END IF;
    SELECT rr.result_payload INTO v_result FROM pipeline.publishing_rollback_receipts_v1 rr WHERE rr.delivery_key=v_delivery;
    IF FOUND THEN RETURN v_result; END IF;
    SELECT ad.* INTO STRICT a FROM pipeline.publishing_release_admissions_v1 ad
        JOIN pipeline.publishing_delivery_attempts_v1 d ON d.admission_key=ad.admission_key WHERE d.delivery_key=v_delivery;
    v_state:=pipeline.lock_publishing_cms_state_v1(a.page_node_key,a.revision_id);
    IF v_state IS DISTINCT FROM v_reserved
    THEN RAISE EXCEPTION 'publishing CMS changed since rollback reservation' USING ERRCODE='AV001'; END IF;
    SELECT * INTO f FROM pipeline.publishing_finalizations_v1 WHERE delivery_key=v_delivery;
    IF FOUND THEN
        IF v_state IS DISTINCT FROM f.cms_after
        THEN RAISE EXCEPTION 'publishing CMS changed since finalization' USING ERRCODE='AV001'; END IF;
        UPDATE site.cms_page_revisions SET revision_status=f.cms_before #>> '{revision,revision_status}',
            updated_at=clock_timestamp() WHERE revision_id=a.revision_id;
        UPDATE site.cms_pages SET current_status=f.cms_before #>> '{page,current_status}',
            current_revision_id=f.cms_before #>> '{page,current_revision_id}',
            rollback_revision_id=f.cms_before #>> '{page,rollback_revision_id}',
            published_at=(f.cms_before #>> '{page,published_at}')::timestamptz,
            updated_at=clock_timestamp() WHERE page_node_key=a.page_node_key;
        UPDATE site.page_nodes SET lifecycle_state=f.cms_before #>> '{node,lifecycle_state}',
            updated_at=clock_timestamp() WHERE page_node_key=a.page_node_key;
        UPDATE site.publish_artifacts SET status='superseded',updated_at=clock_timestamp()
            WHERE artifact_key='publishing-'||v_delivery;
        UPDATE site.publish_artifact_entries SET status='superseded',updated_at=clock_timestamp()
            WHERE artifact_key='publishing-'||v_delivery;
    END IF;
    v_event:='cms-rolled-back-'||v_delivery;
    v_result:=jsonb_build_object('rollback_key',v_key,'superseded_delivery_key',v_delivery,
        'restored',p_previous->'release','verified_at',p_verified_at);
    INSERT INTO site.cms_publish_events(event_key,event_type,page_node_key,scope_signature,revision_id,
        actor_role,causal_step,payload_version,event_payload)
    VALUES(v_event,'seo_page_rolled_back',a.page_node_key,a.scope_signature,a.revision_id,
        'seo_system','publishing.release.rollback','seo_cms_event@1',
        jsonb_build_object('delivery_key',v_delivery,'restored',p_previous->'release'));
    INSERT INTO pipeline.publishing_rollback_receipts_v1(delivery_key,result_payload,event_key,run_id,
        outbox_idempotency_key,outbox_payload_hash)
    VALUES(v_delivery,v_result,v_event,p_run,p_outbox_key,p_payload_hash);
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_publishing_rollback_v1(TEXT,TEXT,TEXT,JSONB,JSONB,JSONB,TEXT,TEXT,TEXT,TEXT) FROM PUBLIC;
-- Exact one-step Publishing admission, reusing existing authenticated
-- Start grant, approval and V2 governance. No grant, new principal policy,
-- deployment or raw mutation capability is installed by this migration.
-- The owner MUST independently attest reciprocal server History and compare
-- the returned BLAKE3 source/command hashes before any private effect.
CREATE FUNCTION pipeline.require_publishing_start_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_operation TEXT,p_sources JSONB)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    g RECORD;a RECORD;h RECORD;b RECORD;
    v_request UUID;v_parent JSONB;v_node JSONB;v_instance TEXT;
    v_expected JSONB;v_inputs JSONB:='{}'::jsonb;v_port_schemas JSONB;
    v_port TEXT;v_schema TEXT;v_artifact TEXT;v_source JSONB;
    v_parent_sha TEXT;v_size BIGINT:=0;v_owner TEXT;v_effect TEXT;
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.one_step_is_separate_login_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_run IS NULL OR p_parent_run IS NULL
       OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_sources IS NULL OR jsonb_typeof(p_sources)<>'object'
       OR octet_length(p_sources::text)>8388608
       OR EXISTS (
           SELECT 1 FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace
           WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
             AND t.relkind IN ('r','p','v','m','f')
             AND (has_any_column_privilege(session_user,t.oid,'INSERT')
               OR has_any_column_privilege(session_user,t.oid,'UPDATE')
               OR has_table_privilege(session_user,t.oid,'DELETE')
               OR has_table_privilege(session_user,t.oid,'TRUNCATE')))
    THEN RAISE EXCEPTION 'Publishing owner identity denied' USING ERRCODE='AV001'; END IF;
    CASE p_operation
      WHEN 'publishing.render_candidate' THEN
        v_owner:='publication_runtime';v_effect:='publication.render';
        v_port_schemas:='{"approved":"cms.approved_revision"}';
      WHEN 'publishing.artifact.materialize' THEN
        v_owner:='publication_runtime';v_effect:='publication.materialize';
        v_port_schemas:='{"candidate":"publishing.rendered_candidate"}';
      WHEN 'publishing.release.check' THEN
        v_owner:='postgres_store';v_effect:='postgres.publication.admission';
        v_port_schemas:='{"approved":"cms.approved_revision","artifact":"publishing.release_artifact","preview":"publishing.preview_assessment"}';
      WHEN 'publishing.release.deliver' THEN
        v_owner:='publication_runtime';v_effect:='publication.deliver';
        v_port_schemas:='{"admission":"publishing.release_admission","artifact":"publishing.release_artifact"}';
      WHEN 'publishing.release.verify' THEN
        v_owner:='publication_runtime';v_effect:='publication.readback';
        v_port_schemas:='{"delivery":"publishing.delivery_receipt","artifact":"publishing.release_artifact"}';
      WHEN 'publishing.release.rollback' THEN
        v_owner:='publication_runtime';v_effect:='publication.rollback';
        v_port_schemas:='{"delivery":"publishing.delivery_receipt","previous":"publishing.release_verification"}';
      ELSE RAISE EXCEPTION 'Publishing operation denied' USING ERRCODE='AV001';
    END CASE;
    IF (SELECT count(*) FROM jsonb_object_keys(p_sources))<>(SELECT count(*) FROM jsonb_object_keys(v_port_schemas))
    THEN RAISE EXCEPTION 'Publishing exact port count denied' USING ERRCODE='AV001'; END IF;
    FOR v_port,v_schema IN SELECT * FROM jsonb_each_text(v_port_schemas) LOOP
        v_source:=p_sources->v_port;
        IF v_source IS NULL OR jsonb_typeof(v_source)<>'array'
        THEN RAISE EXCEPTION 'Publishing source bytes missing' USING ERRCODE='AV001'; END IF;
        IF jsonb_array_length(v_source) NOT BETWEEN 1 AND 524288
        THEN RAISE EXCEPTION 'Publishing source byte budget denied' USING ERRCODE='AV001'; END IF;
        v_size:=v_size+jsonb_array_length(v_source);
    END LOOP;
    IF v_size>524288 THEN RAISE EXCEPTION 'Publishing total source budget denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_parent_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT gr.request_id INTO v_request FROM pipeline.operation_dag_one_step_request_grants_v1 gr
        WHERE gr.run_id=p_run AND gr.tenant_id=v_tenant;
    IF NOT FOUND THEN RAISE EXCEPTION 'Publishing Start grant pending' USING ERRCODE='P0002'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('one-step-request|'||v_request::text,0));
    SELECT * INTO g FROM pipeline.operation_dag_one_step_request_grants_v1 gr
        WHERE gr.request_id=v_request FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Publishing Start grant missing' USING ERRCODE='AV001'; END IF;
    IF g.state IN ('reserved','start_outcome_unknown') AND g.revoked_at IS NULL
       AND g.expires_at>clock_timestamp()
    THEN RAISE EXCEPTION 'Publishing Start confirmation pending' USING ERRCODE='P0002'; END IF;
    SELECT * INTO h FROM pipeline.operation_dag_run_governance_v2
        WHERE parent_workflow_run_id=p_parent_run AND canonical_run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'Publishing governance pending' USING ERRCODE='P0002'; END IF;
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run;
    IF NOT FOUND OR g.state IS DISTINCT FROM 'start_confirmed'
       OR g.run_id IS DISTINCT FROM p_run OR g.tenant_id IS DISTINCT FROM v_tenant
       OR g.operation_revision<>1 OR g.operation_id IS DISTINCT FROM p_operation
       OR g.issued_by=session_user OR g.reserved_by=session_user
       OR h.issued_by=session_user OR b.issued_by=session_user OR h.issued_by=b.issued_by
       OR g.context_key IS DISTINCT FROM h.context_key
       OR g.parent_workflow_id IS DISTINCT FROM h.parent_workflow_id
       OR g.plan_hash IS DISTINCT FROM h.plan_hash
       OR (g.limits->>'max_effect_dispatches')::numeric<>1
       OR (g.limits->>'max_provider_requests')::numeric<>0
       OR (g.limits->>'max_charge_minor_units')::numeric<>0
       OR v_size>(g.limits->>'max_admitted_source_bytes')::numeric
    THEN RAISE EXCEPTION 'Publishing Start denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO a FROM pipeline.operation_dag_one_step_request_approvals_v1 ap
        WHERE ap.authorization_event_id=g.authorization_event_id FOR SHARE;
    IF NOT FOUND OR a.approved_by IN (session_user,g.issued_by,g.reserved_by)
       OR a.request_id IS DISTINCT FROM g.request_id OR a.run_id IS DISTINCT FROM p_run
       OR a.tenant_id IS DISTINCT FROM v_tenant OR a.context_key IS DISTINCT FROM g.context_key
       OR a.principal_id IS DISTINCT FROM g.principal_id OR a.policy_id IS DISTINCT FROM g.policy_id
       OR a.operation_id IS DISTINCT FROM g.operation_id OR a.operation_revision IS DISTINCT FROM 1
       OR a.parent_workflow_id IS DISTINCT FROM g.parent_workflow_id
       OR a.plan_hash IS DISTINCT FROM g.plan_hash OR a.expected_start IS DISTINCT FROM g.expected_start
       OR a.limits IS DISTINCT FROM g.limits
       OR NOT EXISTS (SELECT 1 FROM pipeline.operation_dag_one_step_principal_policies_v1 pol
           WHERE pol.role_name=a.approved_by AND pol.tenant_id=v_tenant
             AND pol.context_key=g.context_key AND pol.principal_id=g.principal_id
             AND pol.policy_id=g.policy_id)
    THEN RAISE EXCEPTION 'Publishing principal approval denied' USING ERRCODE='AV001'; END IF;


    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR v_parent #> '{plan,allowed_effects}' IS DISTINCT FROM jsonb_build_array(v_effect)
       OR jsonb_array_length(v_parent #> '{plan,nodes}') IS DISTINCT FROM 1
    THEN RAISE EXCEPTION 'Publishing exact parent denied' USING ERRCODE='AV001'; END IF;
    v_node:=v_parent #> '{plan,nodes,0}';v_instance:=v_node->>'instance';
    v_expected:=g.expected_start->'source_payload_hashes';
    IF v_instance IS NULL OR octet_length(v_instance) NOT BETWEEN 1 AND 128
       OR v_node->'operation' IS DISTINCT FROM jsonb_build_object('id',p_operation,'revision',1)
       OR v_node->'permitted_effects' IS DISTINCT FROM jsonb_build_array(v_effect)
       OR v_parent->'owner_commands'->v_instance->>'owner' IS DISTINCT FROM v_owner
       OR v_parent->'owner_commands'->v_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->v_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR (SELECT count(*) FROM jsonb_object_keys(v_parent->'owner_commands'))<>1
       OR NOT (g.expected_start->'command_hashes' ? v_instance)
       OR (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))<>1
       OR (SELECT count(*) FROM jsonb_object_keys(v_expected))<>(SELECT count(*) FROM jsonb_object_keys(v_port_schemas))
       OR (SELECT count(*) FROM jsonb_object_keys(v_parent->'admitted'))<>(SELECT count(*) FROM jsonb_object_keys(v_port_schemas))
    THEN RAISE EXCEPTION 'Publishing exact command denied' USING ERRCODE='AV001'; END IF;
    FOR v_port,v_schema IN SELECT * FROM jsonb_each_text(v_port_schemas) LOOP
        v_artifact:=v_node->'inputs'->v_port->>'artifact';
        v_source:=p_sources->v_port;
        IF v_artifact IS NULL OR NOT (v_expected ? v_artifact)
           OR EXISTS(SELECT 1 FROM jsonb_each(v_inputs) previous
               WHERE previous.value->>'artifact'=v_artifact)
           OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM jsonb_build_object('id',v_schema,'revision',1)
           OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
           OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM v_source
        THEN RAISE EXCEPTION 'Publishing exact source denied' USING ERRCODE='AV001'; END IF;
        v_inputs:=v_inputs||jsonb_build_object(v_port,jsonb_build_object('source','external','artifact',v_artifact));
    END LOOP;
    IF v_node->'inputs' IS DISTINCT FROM v_inputs
       OR NOT pipeline.operation_dag_governance_matches_v2(p_run,v_tenant,g.context_key,
          g.parent_workflow_id,p_parent_run,g.plan_hash,v_parent_sha,TRUE)
       OR g.revoked_at IS NOT NULL OR a.revoked_at IS NOT NULL
       OR g.expires_at<=clock_timestamp() OR a.expires_at<=clock_timestamp()
    THEN RAISE EXCEPTION 'Publishing active exact authority denied' USING ERRCODE='AV001'; END IF;
    RETURN jsonb_build_object('tenant_id',v_tenant,'context_key',g.context_key,
        'run_id',p_run::text,'parent_run_id',p_parent_run,'operation_id',p_operation,
        'source_payload_hashes',v_expected,'command_hash',g.expected_start->'command_hashes'->>v_instance);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_publishing_start_v1(UUID,TEXT,BYTEA,TEXT,JSONB) FROM PUBLIC;
-- One durable attempt per canonical Start. The restricted authorization
-- LOGIN cannot read/write raw CMS tables. The already trusted internal
-- publication executor is separate from this narrow admission capability.
CREATE TABLE pipeline.publishing_owner_attempts_v1 (
    run_id UUID PRIMARY KEY REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    parent_run TEXT NOT NULL,
    child_run TEXT NOT NULL,
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    authority JSONB NOT NULL CHECK(jsonb_typeof(authority)='object'),
    send_nonce UUID NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    started_by NAME NOT NULL DEFAULT session_user,
    started_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE pipeline.publishing_owner_results_v1 (
    run_id UUID PRIMARY KEY REFERENCES pipeline.publishing_owner_attempts_v1(run_id),
    result_bytes BYTEA NOT NULL CHECK(octet_length(result_bytes) BETWEEN 1 AND 524288),
    result_sha256 TEXT GENERATED ALWAYS AS (encode(public.digest(result_bytes,'sha256'),'hex')) STORED,
    confirmed_by NAME NOT NULL DEFAULT session_user,
    confirmed_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
ALTER TABLE pipeline.publishing_owner_attempts_v1 ENABLE ROW LEVEL SECURITY;
ALTER TABLE pipeline.publishing_owner_results_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.publishing_owner_attempts_v1,pipeline.publishing_owner_results_v1 FROM PUBLIC;
CREATE TRIGGER publishing_owner_attempt_immutable BEFORE UPDATE OR DELETE
    ON pipeline.publishing_owner_attempts_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE TRIGGER publishing_owner_attempt_no_truncate BEFORE TRUNCATE
    ON pipeline.publishing_owner_attempts_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE TRIGGER publishing_owner_result_immutable BEFORE UPDATE OR DELETE
    ON pipeline.publishing_owner_results_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE TRIGGER publishing_owner_result_no_truncate BEFORE TRUNCATE
    ON pipeline.publishing_owner_results_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();

CREATE FUNCTION pipeline.begin_publishing_owner_v1(
    p_run UUID,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT,p_parent BYTEA,p_operation TEXT,p_sources JSONB)
RETURNS TABLE(authority JSONB,send_permit UUID,result_bytes BYTEA,result_sha256 TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_authority JSONB;v_attempt pipeline.publishing_owner_attempts_v1%ROWTYPE;
BEGIN
    IF p_child_run IS NULL OR octet_length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Publishing execution identity denied' USING ERRCODE='AV001'; END IF;
    v_authority:=pipeline.require_publishing_start_v1(p_run,p_parent_run,p_parent,p_operation,p_sources);
    SELECT * INTO v_attempt FROM pipeline.publishing_owner_attempts_v1 a WHERE a.run_id=p_run;
    IF FOUND THEN
        IF v_attempt.parent_run IS DISTINCT FROM p_parent_run
           OR v_attempt.child_run IS DISTINCT FROM p_child_run
           OR v_attempt.dispatch_key IS DISTINCT FROM p_dispatch
           OR v_attempt.authority IS DISTINCT FROM v_authority
           OR v_attempt.started_by<>session_user
        THEN RAISE EXCEPTION 'Publishing attempt identity differs' USING ERRCODE='AV001'; END IF;
        RETURN QUERY SELECT v_authority,NULL::uuid,r.result_bytes,r.result_sha256
            FROM pipeline.publishing_owner_attempts_v1 a
            LEFT JOIN pipeline.publishing_owner_results_v1 r ON r.run_id=a.run_id
            WHERE a.run_id=p_run;
        RETURN;
    END IF;
    INSERT INTO pipeline.publishing_owner_attempts_v1(run_id,parent_run,child_run,dispatch_key,authority)
        VALUES(p_run,p_parent_run,p_child_run,p_dispatch,v_authority) RETURNING * INTO v_attempt;
    RETURN QUERY SELECT v_authority,v_attempt.send_nonce,NULL::bytea,NULL::text;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.begin_publishing_owner_v1(UUID,TEXT,TEXT,TEXT,BYTEA,TEXT,JSONB) FROM PUBLIC;

CREATE FUNCTION pipeline.confirm_publishing_owner_v1(
    p_run UUID,p_dispatch TEXT,p_nonce UUID,p_result BYTEA)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_attempt pipeline.publishing_owner_attempts_v1%ROWTYPE;v_result JSONB;v_sha TEXT;v_old BYTEA;
BEGIN
    IF NOT pipeline.one_step_is_separate_login_v1() OR p_nonce IS NULL
       OR p_result IS NULL OR octet_length(p_result) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Publishing completion denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    SELECT * INTO v_attempt FROM pipeline.publishing_owner_attempts_v1 a WHERE a.run_id=p_run;
    IF NOT FOUND OR v_attempt.started_by<>session_user OR v_attempt.send_nonce IS DISTINCT FROM p_nonce
       OR v_attempt.dispatch_key IS DISTINCT FROM p_dispatch
       OR v_attempt.authority->>'tenant_id' IS DISTINCT FROM pipeline.current_session_tenant_v1()
    THEN RAISE EXCEPTION 'Publishing completion identity denied' USING ERRCODE='AV001'; END IF;
    v_result:=convert_from(p_result,'UTF8')::jsonb;
    IF v_result->>'dispatch_execution_key' IS DISTINCT FROM p_dispatch
       OR jsonb_typeof(v_result->'outputs') IS DISTINCT FROM 'object'
       OR jsonb_typeof(v_result->'receipt_bytes') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_result->'receipt_bytes')=0
    THEN RAISE EXCEPTION 'Publishing completion shape denied' USING ERRCODE='AV001'; END IF;
    SELECT r.result_bytes,r.result_sha256 INTO v_old,v_sha
        FROM pipeline.publishing_owner_results_v1 r WHERE r.run_id=p_run;
    IF FOUND THEN
        IF v_old IS DISTINCT FROM p_result
        THEN RAISE EXCEPTION 'Publishing completion replay differs' USING ERRCODE='AV001'; END IF;
        RETURN v_sha;
    END IF;
    INSERT INTO pipeline.publishing_owner_results_v1(run_id,result_bytes)
        VALUES(p_run,p_result) RETURNING result_sha256 INTO v_sha;
    RETURN v_sha;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.confirm_publishing_owner_v1(UUID,TEXT,UUID,BYTEA) FROM PUBLIC;
COMMIT;
