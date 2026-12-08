-- Immutable judgments about exact source fragments; no synthetic claim.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE kb.source_fragment_decision_revisions_v1 (
    context_key TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    decision_key TEXT NOT NULL,
    revision BIGINT NOT NULL CHECK(revision>0),
    decision_doc JSONB NOT NULL CHECK(jsonb_typeof(decision_doc)='object'),
    recorded_by TEXT NOT NULL CHECK(octet_length(recorded_by) BETWEEN 1 AND 256),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL CHECK(octet_length(instance) BETWEEN 1 AND 128),
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    PRIMARY KEY(context_key,decision_key,revision),
    UNIQUE(run_id,instance),
    CHECK(octet_length(decision_doc::text)<=131072)
);
ALTER TABLE kb.source_fragment_decision_revisions_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON kb.source_fragment_decision_revisions_v1 FROM PUBLIC;
CREATE TRIGGER source_fragment_decision_immutable BEFORE UPDATE OR DELETE
    ON kb.source_fragment_decision_revisions_v1 FOR EACH ROW EXECUTE FUNCTION kb.guard_knowledge_candidate_immutable_v1();
CREATE TRIGGER source_fragment_decision_no_truncate BEFORE TRUNCATE
    ON kb.source_fragment_decision_revisions_v1 FOR EACH STATEMENT EXECUTE FUNCTION kb.guard_knowledge_candidate_immutable_v1();

CREATE FUNCTION pipeline.source_fragment_record_v1(r kb.source_fragment_decision_revisions_v1,v_tenant TEXT)
RETURNS JSONB LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('decision',r.decision_doc,
        'recorded_by',CASE WHEN EXISTS(
            SELECT 1 FROM pipeline.operation_dag_business_runs_v1 b
            WHERE b.run_id=r.run_id AND b.tenant_id=v_tenant AND b.context_key=r.context_key
              AND b.policy_principal_id=r.recorded_by) THEN r.recorded_by END,
        'recorded_at_utc_seconds',floor(extract(epoch FROM r.recorded_at))::bigint,
        'dispatch_key',r.dispatch_key)
$$;
REVOKE ALL ON FUNCTION pipeline.source_fragment_record_v1(kb.source_fragment_decision_revisions_v1,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.record_source_fragment_decision_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_key TEXT;v_expected BIGINT;v_revision BIGINT;
    v_sha TEXT;v_principal TEXT;v_material JSONB;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_row kb.source_fragment_decision_revisions_v1%ROWTYPE;
    v_previous kb.source_fragment_decision_revisions_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 131072
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Fragment decision input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_key:=v_req->>'decision_key';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_req->>'conclusion','') NOT IN ('confirm','reject','clarify','needs_research')
       OR jsonb_typeof(v_req->'reason') IS DISTINCT FROM 'string'
       OR octet_length(v_req->>'reason') NOT BETWEEN 1 AND 4096
       OR btrim(v_req->>'reason')<>v_req->>'reason'
       OR jsonb_typeof(v_req->'evidence') IS DISTINCT FROM 'object'
       OR jsonb_typeof(v_req#>'{evidence,source}') IS DISTINCT FROM 'object'
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['source_key','snapshot_ref','section_id']) AS keys(key)
            WHERE jsonb_typeof((v_req#>'{evidence,source}')->key) IS DISTINCT FROM 'string'
               OR octet_length((v_req#>'{evidence,source}')->>key) NOT BETWEEN 1 AND
                   CASE WHEN key='source_key' THEN 4096 ELSE 512 END)
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['expected_revision','revision']) AS keys(key)
            WHERE jsonb_typeof(v_req->key) IS DISTINCT FROM 'number'
               OR coalesce(v_req->>key,'') !~ '^[0-9]+$')
    THEN RAISE EXCEPTION 'Fragment decision scope denied' USING ERRCODE='AV001'; END IF;
    IF (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_req->>'revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Fragment decision revision denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;v_revision:=(v_req->>'revision')::bigint;
    IF v_revision<>v_expected+1 THEN RAISE EXCEPTION 'Fragment decision revision invalid' USING ERRCODE='AV005'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.source_fragment_decision.record',
        'postgres_store','postgres.knowledge.source_fragment_decision.record','knowledge.source_fragment_decision');
    SELECT policy_principal_id INTO v_principal FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant AND context_key=v_context;
    IF v_principal IS NULL THEN RAISE EXCEPTION 'Fragment decision principal missing' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('source-fragment-decision|'||v_context||'|'||v_key,0));
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_row FROM kb.source_fragment_decision_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_row.dispatch_key IS DISTINCT FROM p_dispatch OR v_row.input_sha256 IS DISTINCT FROM v_sha
           OR v_row.decision_doc IS DISTINCT FROM v_req OR v_row.recorded_by IS DISTINCT FROM v_principal
        THEN RAISE EXCEPTION 'Fragment decision receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        SELECT * INTO v_previous FROM kb.source_fragment_decision_revisions_v1
            WHERE context_key=v_context AND decision_key=v_key ORDER BY revision DESC LIMIT 1;
        IF coalesce(v_previous.revision,0)<>v_expected
           OR (v_previous.revision IS NOT NULL AND v_previous.decision_doc->'evidence' IS DISTINCT FROM v_req->'evidence')
        THEN RAISE EXCEPTION 'Fragment decision revision or identity changed' USING ERRCODE='AV005'; END IF;
        -- The typed owner validates the actual immutable section and exact
        -- BLAKE3/UTF-8 quote before committing this transaction.
        INSERT INTO kb.source_fragment_decision_revisions_v1
            (context_key,decision_key,revision,decision_doc,recorded_by,run_id,instance,dispatch_key,input_sha256)
            VALUES(v_context,v_key,v_revision,v_req,v_principal,p_run,p_instance,p_dispatch,v_sha)
            RETURNING * INTO v_row;
    END IF;
    v_material:=pipeline.resolve_knowledge_source_section_v1(v_context,v_tenant,v_req->'scope',v_req#>'{evidence,source}');
    RETURN jsonb_build_object('record',pipeline.source_fragment_record_v1(v_row,v_tenant),'material',v_material);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_source_fragment_decision_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.read_source_fragment_decision_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_key TEXT;v_kind TEXT;v_revision BIGINT;
    v_row kb.source_fragment_decision_revisions_v1%ROWTYPE;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
    THEN RAISE EXCEPTION 'Fragment read input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_key:=v_req->>'decision_key';v_kind:=v_req#>>'{version,kind}';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_kind,'') NOT IN ('current','exact')
    THEN RAISE EXCEPTION 'Fragment read scope denied' USING ERRCODE='AV001'; END IF;
    IF v_kind='exact' THEN
        IF jsonb_typeof(v_req#>'{version,revision}') IS DISTINCT FROM 'number'
           OR coalesce(v_req#>>'{version,revision}','') !~ '^[0-9]+$'
           OR (v_req#>>'{version,revision}')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'Fragment read revision denied' USING ERRCODE='AV001'; END IF;
        v_revision:=(v_req#>>'{version,revision}')::bigint;
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.source_fragment_decision.read',
        'postgres_store','postgres.knowledge.source_fragment_decision.read','knowledge.source_fragment_decision_read');
    SELECT * INTO v_row FROM kb.source_fragment_decision_revisions_v1
        WHERE context_key=v_context AND decision_key=v_key AND (v_revision IS NULL OR revision=v_revision)
        ORDER BY revision DESC LIMIT 1;
    IF NOT FOUND THEN RETURN NULL; END IF;
    RETURN jsonb_build_object('record',pipeline.source_fragment_record_v1(v_row,v_tenant),
        'material',pipeline.resolve_knowledge_source_section_v1(v_context,v_tenant,v_row.decision_doc->'scope',
            v_row.decision_doc#>'{evidence,source}'));
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_source_fragment_decision_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
