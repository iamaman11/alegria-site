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
    p_candidate_hash TEXT,p_materialization_key TEXT,p_approved JSONB)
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
        origin,candidate_hash,materialization_key,approved_payload,result_payload,checked_at)
    VALUES(v_key,p_tenant,p_context,p_scope,v_identity->>'page_node_key',
        v_identity->>'revision_id',p_origin,p_candidate_hash,p_materialization_key,
        p_approved,v_result,v_at);
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_publishing_admission_v1(
    TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;

-- Durable reservation preceding any external effect. The reservation MUST
-- commit before an upload. A duplicate reservation never permits a new
-- upload; unresolved outcomes require independent reconciliation. The future
-- runtime also has to hold the existing site-wide publication lock across IO.
CREATE TABLE pipeline.publishing_delivery_attempts_v1 (
    delivery_key TEXT PRIMARY KEY CHECK(delivery_key ~ '^[0-9a-f]{64}$'),
    admission_key TEXT NOT NULL UNIQUE
        REFERENCES pipeline.publishing_release_admissions_v1(admission_key),
    origin TEXT NOT NULL,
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

-- A later resolution operation will append the actual outcome. Until that
-- exists, the private reservation core must refuse another origin delivery.
CREATE INDEX publishing_delivery_origin_v1
    ON pipeline.publishing_delivery_attempts_v1(origin);

CREATE FUNCTION pipeline.reserve_publishing_delivery_v1(
    p_tenant TEXT,p_context TEXT,p_origin TEXT,p_admission JSONB)
RETURNS TABLE(delivery_key TEXT,newly_reserved BOOLEAN)
LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    a pipeline.publishing_release_admissions_v1%ROWTYPE;
    v_key TEXT;v_existing TEXT;v_selected JSONB;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR p_admission IS NULL OR jsonb_typeof(p_admission)<>'object'
    THEN RAISE EXCEPTION 'publishing delivery input denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO a FROM pipeline.publishing_release_admissions_v1
        WHERE admission_key=p_admission->>'admission_key';
    IF NOT FOUND OR a.tenant_id IS DISTINCT FROM p_tenant
       OR a.context_key IS DISTINCT FROM p_context OR a.origin IS DISTINCT FROM p_origin
       OR a.result_payload IS DISTINCT FROM p_admission
    THEN RAISE EXCEPTION 'publishing exact admission missing' USING ERRCODE='AV001'; END IF;
    v_selected:=pipeline.select_cms_approved_revision_v1(
        p_tenant,p_context,a.approved_payload->'revision',a.approved_payload->'decision');
    IF v_selected IS DISTINCT FROM a.approved_payload
    THEN RAISE EXCEPTION 'publishing approval no longer current' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('publishing-origin|'||p_origin,0));
    SELECT d.delivery_key INTO v_existing FROM pipeline.publishing_delivery_attempts_v1 d
        WHERE d.admission_key=a.admission_key;
    IF FOUND THEN RETURN QUERY SELECT v_existing,FALSE; RETURN; END IF;
    IF EXISTS(SELECT 1 FROM pipeline.publishing_delivery_attempts_v1 d WHERE d.origin=p_origin)
    THEN RAISE EXCEPTION 'publishing delivery outcome unresolved' USING ERRCODE='AV001'; END IF;
    v_key:=encode(public.digest('publishing-delivery-v1|'||a.admission_key,'sha256'),'hex');
    INSERT INTO pipeline.publishing_delivery_attempts_v1(delivery_key,admission_key,origin)
        VALUES(v_key,a.admission_key,p_origin);
    RETURN QUERY SELECT v_key,TRUE;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.reserve_publishing_delivery_v1(TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;
COMMIT;
