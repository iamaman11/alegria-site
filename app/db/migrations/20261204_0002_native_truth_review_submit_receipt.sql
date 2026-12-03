-- Independent Truth review submission: reuse the canonical vote transaction.
-- No new approval mechanism, direct table grants or installed route.
-- The restricted caller must independently attest the actual child History.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.truth_review_submit_receipts_v1 (
    receipt_id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    request_id UUID NOT NULL UNIQUE REFERENCES pipeline.operation_dag_one_stev_request_grants_v1(request_id),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance_id TEXT NOT NULL CHECK (octet_length(instance_id) BETWEEN 1 AND 128),
    tenant_id TEXT NOT NULL,
    principal_id TEXT NOT NULL,
    parent_run TEXT NOT NULL REFERENCES pipeline.operation_dag_run_governance_v2(parent_workflow_run_id),
    child_run TEXT NOT NULL,
    dispatch_key TEXT NOT NULL UNIQUE CHECK (dispatch_key ~ '^[0-9a-f]{64}$'),
    task_sha256 TEXT NOT NULL CHECK (task_sha256 ~ '^[0-9a-f]{64}$'),
    decision_sha256 TEXT NOT NULL CHECK (decision_sha256 ~ '^[0-9a-f]{64}$'),
    task_key TEXT NOT NULL,
    context_key TEXT NOT NULL,
    candidate_id TEXT NOT NULL,
    source_snapshot_hash TEXT NOT NULL,
    claim_digest TEXT NOT NULL CHECK (claim_digest ~ '^[0-9a-f]{64}$'),
    decision TEXT NOT NULL CHECK (decision IN ('approve','reject','request_changes')),
    queue_state TEXT NOT NULL,
    recording TEXT NOT NULL CHECK (recording IN ('recorded','already_recorded')),
    recorded_by NAME NOT NULL DEFAULT session_user,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(run_id,instance_id)
);
ALTER TABLE pipeline.truth_review_submit_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.truth_review_submit_receipts_v1 FROM PUBLIC;
CREATE TRIGGER truth_review_submit_receipt_immutable
    BEFORE UPDATE OR DELETE ON pipeline.truth_review_submit_receipts_v1
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_truth_review_receipt_immutable_v1();
CREATE TRIGGER truth_review_submit_receipt_no_truncate
    BEFORE TRUNCATE ON pipeline.truth_review_submit_receipts_v1
    FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_truth_review_receipt_immutable_v1();

CREATE FUNCTION pipeline.execute_truth_review_submit_v1(
    p_run UUID,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT,
    p_parent BYTEA,p_task BYTEA,p_decision BYTEA)
RETURNS TABLE(receipt_id UUID,task_key TEXT,context_key TEXT,candidate_id TEXT,
    source_snapshot_hash TEXT,claim_digest TEXT,decision TEXT,queue_state TEXT,recording TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    g RECORD;a RECORD;r RECORD;t RECORD;
    v_request UUID;v_run UUID:=p_run;v_parent JSONB;v_task JSONB;v_decision JSONB;v_node JSONB;
    v_instance TEXT;v_task_artifact TEXT;v_decision_artifact TEXT;
    v_parent_sha TEXT;v_task_sha TEXT;v_decision_sha TEXT;
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.one_step_is_separate_login_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_run IS NULL
       OR p_parent_run IS NULL OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_child_run IS NULL OR octet_length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_task IS NULL OR octet_length(p_task) NOT BETWEEN 1 AND 524288
       OR p_decision IS NULL OR octet_length(p_decision) NOT BETWEEN 1 AND 524288
       OR EXISTS (
          SELECT 1 FROM pg_catalog.pg_class c
          JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
          WHERE (n.nspname,c.relname) IN (
            ('pipeline','truth_review_submit_receipts_v1'),('site','seo_hitl_tasks'),
            ('extracted','rule_candidates'),('raw','sections'),('raw','pages'),
            ('pipeline','operation_dag_business_runs_v1'),
            ('pipeline','operation_dag_run_governance_v2'),
            ('pipeline','operation_dag_one_stev_request_grants_v1'),
            ('pipeline','operation_dag_one_stev_request_approvals_v1'),
            ('pipeline','operation_dag_one_step_principal_policies_v1'),
            ('pipeline','operation_dag_one_step_start_principals_v1'))
          AND (has_any_column_privilege(session_user,c.oid,'INSERT')
             OR has_any_column_privilege(session_user,c.oid,'UPDATE')
             OR has_table_privilege(session_user,c.oid,'DELETE')
             OR has_table_privilege(session_user,c.oid,'TRUNCATE')))
       OR has_any_column_privilege(session_user,
           'pipeline.truth_review_submit_receipts_v1','SELECT')
    THEN
        RAISE EXCEPTION 'Truth review submit identity or bounds denied' USING ERRCODE='AV001';
    END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_task:=convert_from(p_task,'UTF8')::jsonb;
    v_decision:=convert_from(p_decision,'UTF8')::jsonb;
    IF jsonb_typeof(v_task) IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_task))<>5
       OR EXISTS (SELECT 1 FROM unnest(ARRAY['task_key','context_key','candidate_id',
            'source_snapshot_hash','claim_digest']) k
            WHERE jsonb_typeof(v_task->k) IS DISTINCT FROM 'string'
               OR btrim(v_task->>k)='')
       OR (v_task->>'claim_digest') !~ '^[0-9a-f]{64}$'
       OR jsonb_typeof(v_decision) IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_decision))<>2
       OR jsonb_typeof(v_decision->'decision') IS DISTINCT FROM 'string'
       OR jsonb_typeof(v_decision->'reason') IS DISTINCT FROM 'string'
       OR v_decision->>'decision' NOT IN ('approve','reject','request_changes')
    THEN
        RAISE EXCEPTION 'Truth review submit DTO denied' USING ERRCODE='AV001';
    END IF;
    SELECT gr.request_id INTO v_request FROM pipeline.operation_dag_one_stev_request_grants_v1 gr
        WHERE gr.run_id=v_run AND gr.tenant_id=v_tenant;
    IF NOT FOUND THEN RAISE EXCEPTION 'Truth review submit grant pending' USING ERRCODE='P0002'; END IF;
    -- Match the context-first lock order of the canonical Truth vote.
    PERFORM pg_advisory_xact_lock(hashtextextended('truth-context|'||(v_task->>'context_key'),0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||v_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||v_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('one-step-request|'||v_request::text,0));
    v_parent_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    v_task_sha:=encode(public.digest(p_task,'sha256'),'hex');
    v_decision_sha:=encode(public.digest(p_decision,'sha256'),'hex');
    SELECT * INTO g FROM pipeline.operation_dag_one_stev_request_grants_v1 gr
        WHERE gr.request_id=v_request FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Truth review submit grant pending' USING ERRCODE='P0002'; END IF;
    IF g.state IN ('reserved','start_outcome_unknown') AND g.revoked_at IS NULL
       AND g.expires_at>clock_timestamp() THEN
        RAISE EXCEPTION 'Truth review submit Start confirmation pending' USING ERRCODE='P0002';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pipeline.operation_dag_run_governance_v2 h
        WHERE h.parent_workflow_run_id=p_parent_run AND h.canonical_run_id=v_run) THEN
        RAISE EXCEPTION 'Truth review submit governance pending' USING ERRCODE='P0002';
    END IF;
    IF g.run_id IS DISTINCT FROM v_run OR g.tenant_id IS DISTINCT FROM v_tenant
       OR g.context_key IS DISTINCT FROM v_task->>'context_key'
       OR g.policy_id<>'truth-reviewer-v1'
       OR g.operation_id<>'truth.review.submit' OR g.operation_revision<>1
       OR g.state<>'start_confirmed' OR g.issued_by=session_user OR g.reserved_by=session_user
       OR (g.limits->>'max_effect_dispatches')::numeric<>1
       OR (g.limits->>'max_provider_requests')::numeric<>0
       OR (g.limits->>'max_charge_minor_units')::numeric<>0
       OR octet_length(p_task)+octet_length(p_decision)>(g.limits->>'max_admitted_source_bytes')::numeric
       OR NOT pipeline.operation_dag_governance_matches_v2(
           v_run,v_tenant,g.context_key,g.parent_workflow_id,p_parent_run,g.plan_hash,v_parent_sha,FALSE)
       OR EXISTS (SELECT 1 FROM pipeline.operation_dag_run_governance_v2 h
           WHERE h.parent_workflow_run_id=p_parent_run AND h.issued_by=session_user)
       OR EXISTS (SELECT 1 FROM pipeline.operation_dag_business_runs_v1 b
           WHERE b.run_id=v_run AND b.issued_by=session_user)
    THEN
        RAISE EXCEPTION 'Truth review submit exact Start denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO a FROM pipeline.operation_dag_one_stev_request_approvals_v1 ap
        WHERE ap.authorization_event_id=g.authorization_event_id FOR SHARE;
    IF NOT FOUND OR a.approved_by IN (session_user,g.issued_by,g.reserved_by)
       OR a.request_id IS DISTINCT FROM v_request OR a.run_id IS DISTINCT FROM v_run
       OR a.tenant_id IS DISTINCT FROM v_tenant OR a.context_key IS DISTINCT FROM g.context_key
       OR a.principal_id IS DISTINCT FROM g.principal_id OR a.policy_id IS DISTINCT FROM g.policy_id
       OR a.operation_id IS DISTINCT FROM g.operation_id OR a.operation_revision IS DISTINCT FROM g.operation_revision
       OR a.parent_workflow_id IS DISTINCT FROM g.parent_workflow_id
       OR a.plan_hash IS DISTINCT FROM g.plan_hash OR a.expected_start IS DISTINCT FROM g.expected_start
       OR a.limits IS DISTINCT FROM g.limits
       OR NOT EXISTS (SELECT 1 FROM pipeline.operation_dag_one_step_principal_policies_v1 pol
           WHERE pol.role_name=a.approved_by AND pol.tenant_id=v_tenant
             AND pol.context_key=g.context_key AND pol.principal_id=g.principal_id
             AND pol.policy_id=g.policy_id)
    THEN
        RAISE EXCEPTION 'Truth review submit reviewer not authenticated' USING ERRCODE='AV001';
    END IF;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM v_run::text
       OR jsonb_array_length(v_parent #> '{plan,nodes}') IS DISTINCT FROM 1
       OR v_parent #> '{plan,allowed_effects}' IS DISTINCT FROM '["truth.review.submit"]'::jsonb
    THEN RAISE EXCEPTION 'Truth review submit parent denied' USING ERRCODE='AV001'; END IF;
    v_node:=v_parent #> '{plan,nodes,0}';
    v_instance:=v_node->>'instance';
    v_task_artifact:=v_node #>> '{inputs,task,artifact}';
    v_decision_artifact:=v_node #>> '{inputs,decision,artifact}';
    IF v_instance IS NULL OR octet_length(v_instance) NOT BETWEEN 1 AND 128
       OR v_task_artifact IS NULL OR v_decision_artifact IS NULL OR v_task_artifact=v_decision_artifact
       OR v_node->'operation' IS DISTINCT FROM '{"id":"truth.review.submit","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["truth.review.submit"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object(
            'task',jsonb_build_object('source','external','artifact',v_task_artifact),
            'decision',jsonb_build_object('source','external','artifact',v_decision_artifact))
       OR (SELECT count(*) FROM jsonb_object_keys(v_parent->'admitted'))<>2
       OR (SELECT count(*) FROM jsonb_object_keys(v_parent->'owner_commands'))<>1
       OR v_parent->'owner_commands'->v_instance->>'owner' IS DISTINCT FROM 'postgres_store'
       OR v_parent->'owner_commands'->v_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->v_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR g.expected_start->'command_hashes'->>v_instance IS DISTINCT FROM encode(public.digest('{}','sha256'),'hex')
       OR g.expected_start->'source_payload_hashes' IS DISTINCT FROM
            jsonb_build_object(v_task_artifact,v_task_sha,v_decision_artifact,v_decision_sha)
       OR v_parent->'admitted'->v_task_artifact->'schema' IS DISTINCT FROM '{"id":"truth.review_task","revision":1}'::jsonb
       OR v_parent->'admitted'->v_decision_artifact->'schema' IS DISTINCT FROM '{"id":"truth.reviewer_decision","revision":1}'::jsonb
       OR v_parent->'admitted'->v_task_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR v_parent->'admitted'->v_decision_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR v_parent->'admitted'->v_task_artifact->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_task,i) FROM generate_series(0,octet_length(p_task)-1) i))
       OR v_parent->'admitted'->v_decision_artifact->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_decision,i) FROM generate_series(0,octet_length(p_decision)-1) i))
    THEN RAISE EXCEPTION 'Truth review submit exact inputs denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO r FROM pipeline.truth_review_submit_receipts_v1 rr WHERE rr.request_id=v_request;
    IF FOUND THEN
        IF r.run_id<>v_run OR r.instance_id<>v_instance OR r.tenant_id<>v_tenant
           OR r.principal_id<>g.principal_id OR r.parent_run<>p_parent_run OR r.child_run<>p_child_run
           OR r.dispatch_key<>p_dispatch OR r.task_sha256<>v_task_sha
           OR r.decision_sha256<>v_decision_sha OR r.recorded_by<>session_user
        THEN RAISE EXCEPTION 'Truth review submit receipt conflict' USING ERRCODE='AV001'; END IF;
    ELSE
        IF g.revoked_at IS NOT NULL OR g.expires_at<=clock_timestamp()
           OR a.revoked_at IS NOT NULL OR a.expires_at<=clock_timestamp()
           OR NOT pipeline.operation_dag_governance_matches_v2(
              v_run,v_tenant,g.context_key,g.parent_workflow_id,p_parent_run,g.plan_hash,v_parent_sha,TRUE)
        THEN RAISE EXCEPTION 'Truth review submit authority inactive' USING ERRCODE='AV001'; END IF;
        SELECT * INTO STRICT t FROM site.record_truth_review_vote_v1(
            v_task->>'task_key','truth_reviewer',g.principal_id,v_tenant,
            g.context_key,v_task->>'candidate_id',v_task->>'source_snapshot_hash',v_task->>'claim_digest',
            v_decision->>'decision',v_decision->>'reason');
        INSERT INTO pipeline.truth_review_submit_receipts_v1 AS rr
            (request_id,run_id,instance_id,tenant_id,principal_id,parent_run,child_run,dispatch_key,
             task_sha256,decision_sha256,task_key,context_key,candidate_id,source_snapshot_hash,
             claim_digest,decision,queue_state,recording)
        VALUES(v_request,v_run,v_instance,v_tenant,g.principal_id,p_parent_run,p_child_run,p_dispatch,
             v_task_sha,v_decision_sha,t.task_key,t.context_key,t.candidate_id,t.source_snapshot_hash,
             t.claim_digest,v_decision->>'decision',t.queue_state,t.recording)
        RETURNING rr.* INTO r;
    END IF;
    RETURN QUERY SELECT r.receipt_id,r.task_key,r.context_key,r.candidate_id,r.source_snapshot_hash,
        r.claim_digest,r.decision,r.queue_state,r.recording;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.execute_truth_review_submit_v1(UUID,TEXT,TEXT,TEXT,BYTEA,BYTEA,BYTEA) FROM PUBLIC;
COMMIT;
