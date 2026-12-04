-- Atomic exact Review request for the existing native PostgreSQL owner.
-- Independent business root + exact Temporal Start governance, no new
-- human approval or direct queue DML grant. The caller attests server
-- History before invoking this single transactional capability.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.truth_review_request_receipts_v1 (
    receipt_id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance_id TEXT NOT NULL CHECK (octet_length(instance_id) BETWEEN 1 AND 128),
    tenant_id TEXT NOT NULL,
    parent_run TEXT NOT NULL REFERENCES pipeline.operation_dag_run_governance_v2(parent_workflow_run_id),
    child_run TEXT NOT NULL,
    dispatch_key TEXT NOT NULL UNIQUE CHECK (dispatch_key ~ '^[0-9a-f]{64}$'),
    source_sha256 TEXT NOT NULL CHECK (source_sha256 ~ '^[0-9a-f]{64}$'),
    context_key TEXT NOT NULL,
    candidate_id TEXT NOT NULL,
    source_snapshot_hash TEXT NOT NULL,
    task_key TEXT NOT NULL,
    claim_digest TEXT NOT NULL CHECK (claim_digest ~ '^[0-9a-f]{64}$'),
    recorded_by NAME NOT NULL DEFAULT session_user,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(run_id,instance_id)
);
ALTER TABLE pipeline.truth_review_request_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.truth_review_request_receipts_v1 FROM PUBLIC;

CREATE FUNCTION pipeline.guard_truth_review_receipt_immutable_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'Truth review receipt is immutable' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_truth_review_receipt_immutable_v1() FROM PUBLIC;
CREATE TRIGGER truth_review_request_receipt_immutable
    BEFORE UPDATE OR DELETE ON pipeline.truth_review_request_receipts_v1
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_truth_review_receipt_immutable_v1();
CREATE TRIGGER truth_review_request_receipt_no_truncate
    BEFORE TRUNCATE ON pipeline.truth_review_request_receipts_v1
    FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_truth_review_receipt_immutable_v1();

CREATE FUNCTION pipeline.execute_truth_review_request_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_parent_run TEXT,p_child_run TEXT,
    p_dispatch TEXT,p_parent BYTEA,p_source BYTEA)
RETURNS TABLE(receipt_id UUID,task_key TEXT,context_key TEXT,candidate_id TEXT,
    source_snapshot_hash TEXT,claim_digest TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE g RECORD;b RECORD;r RECORD;t RECORD;
    v_parent JSONB;v_node JSONB;v_case JSONB;v_artifact TEXT;v_source_sha TEXT;v_parent_sha TEXT;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.one_step_is_separate_login_v1()
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_run IS NULL OR p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent_run IS NULL OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_child_run IS NULL OR octet_length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_source IS NULL OR octet_length(p_source) NOT BETWEEN 1 AND 524288
       OR EXISTS (
          SELECT 1 FROM unnest(ARRAY[
           'pipeline.truth_review_request_receipts_v1','site.seo_hitl_tasks',
           'extracted.rule_candidates','raw.sections','raw.pages',
           'pipeline.operation_dag_business_runs_v1','pipeline.operation_dag_run_governance_v2',
           'pipeline.operation_dag_external_source_attestations_v1',
           'pipeline.operation_dag_one_step_request_grants_v1',
           'pipeline.operation_dag_one_step_request_approvals_v1'
          ]) AS rel(name)
          WHERE has_any_column_privilege(session_user,rel.name,'INSERT')
             OR has_any_column_privilege(session_user,rel.name,'UPDATE')
             OR has_table_privilege(session_user,rel.name,'DELETE')
             OR has_table_privilege(session_user,rel.name,'TRUNCATE'))
       OR has_any_column_privilege(session_user,'pipeline.truth_review_request_receipts_v1','SELECT') THEN
        RAISE EXCEPTION 'Truth review request owner identity denied' USING ERRCODE='AV001';
    END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_case:=convert_from(p_source,'UTF8')::jsonb;
    IF jsonb_typeof(v_case) IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_case))<>3
       OR jsonb_typeof(v_case->'context_key') IS DISTINCT FROM 'string'
       OR jsonb_typeof(v_case->'candidate_id') IS DISTINCT FROM 'string'
       OR jsonb_typeof(v_case->'source_snapshot_hash') IS DISTINCT FROM 'string' THEN
        RAISE EXCEPTION 'Truth review request case shape denied' USING ERRCODE='AV001';
    END IF;
    -- Serialize with the existing Truth context writers first (same order
    -- as PG reconcile); business/governance locks prevent active revocation
    -- between the authority check and the effect/receipt commit.
    PERFORM pg_advisory_xact_lock(hashtextextended('truth-context|'||(v_case->>'context_key'),0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT * INTO g FROM pipeline.operation_dag_run_governance_v2 h
        WHERE h.parent_workflow_run_id=p_parent_run AND h.canonical_run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'Truth review governance pending' USING ERRCODE='P0002'; END IF;
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 br WHERE br.run_id=p_run;
    v_parent_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    v_source_sha:=encode(public.digest(p_source,'sha256'),'hex');
    IF g.issued_by=session_user OR b.issued_by=session_user OR g.issued_by=b.issued_by
       OR g.context_key IS DISTINCT FROM v_case->>'context_key'
       OR NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,g.context_key,
            g.parent_workflow_id,p_parent_run,g.plan_hash,v_parent_sha,FALSE)
       OR v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR ((v_parent #> '{plan,allowed_effects}') @> '["truth.review.request"]'::jsonb) IS DISTINCT FROM TRUE
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
            WHERE n->>'instance'=p_instance)<>1 THEN
        RAISE EXCEPTION 'Truth review request authority or plan denied' USING ERRCODE='AV001';
    END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_artifact:=v_node #>> '{inputs,case,artifact}';
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM '{"id":"truth.review.request","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["truth.review.request"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('case',
            jsonb_build_object('source','external','artifact',v_artifact))
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'postgres_store'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM '{"id":"truth.review_case","revision":1}'::jsonb
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_source,i) FROM generate_series(0,octet_length(p_source)-1) i)) THEN
        RAISE EXCEPTION 'Truth review request exact input denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO r FROM pipeline.truth_review_request_receipts_v1 rr
        WHERE rr.run_id=p_run AND rr.instance_id=p_instance;
    IF FOUND THEN
        IF r.tenant_id<>p_tenant OR r.parent_run<>p_parent_run OR r.child_run<>p_child_run
           OR r.dispatch_key<>p_dispatch OR r.source_sha256<>v_source_sha OR r.recorded_by<>session_user THEN
            RAISE EXCEPTION 'Truth review request receipt conflict' USING ERRCODE='AV001';
        END IF;
    ELSE
        IF NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,g.context_key,
            g.parent_workflow_id,p_parent_run,g.plan_hash,v_parent_sha,TRUE) THEN
            RAISE EXCEPTION 'Truth review request requires active authority' USING ERRCODE='AV001';
        END IF;
        SELECT * INTO STRICT t FROM site.request_truth_candidate_review_exact_v1(
            p_tenant,p_run::text,g.context_key,v_case->>'candidate_id',v_case->>'source_snapshot_hash');
        INSERT INTO pipeline.truth_review_request_receipts_v1 AS rr
            (run_id,instance_id,tenant_id,parent_run,child_run,dispatch_key,source_sha256,
             context_key,candidate_id,source_snapshot_hash,task_key,claim_digest)
        VALUES(p_run,p_instance,p_tenant,p_parent_run,p_child_run,p_dispatch,v_source_sha,
             t.context_key,t.candidate_id,t.source_snapshot_hash,t.task_key,t.claim_digest)
        RETURNING rr.* INTO r;
    END IF;
    RETURN QUERY SELECT r.receipt_id,r.task_key,r.context_key,r.candidate_id,
        r.source_snapshot_hash,r.claim_digest;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.execute_truth_review_request_v1(
    UUID,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA) FROM PUBLIC;

COMMIT;
