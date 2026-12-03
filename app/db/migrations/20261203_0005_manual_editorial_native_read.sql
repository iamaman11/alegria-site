-- Restricted read for the native ED-02 completion owner. No new table,
-- direct inbox SELECT, automatic grants, or execution route. SQL binds the
-- exact attested parent; Rust must still check the sealed BLAKE3 hashes and
-- independently attest the actual Child and ValidateOnly Histories.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.read_manual_editorial_completion_input_v1(
    p_run UUID,p_parent_run TEXT,p_parent_bytes BYTEA,p_submission_bytes BYTEA)
RETURNS TABLE(grant_id UUID,task_input_bytes BYTEA,source_hash TEXT,command_hash TEXT)
LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    v_tenant TEXT := pipeline.current_session_tenant_v1();
    g RECORD; approval RECORD; task RECORD; origin RECORD;
    v_parent JSONB; v_node JSONB; v_input JSONB; v_submission JSONB;
    v_artifact TEXT; v_instance TEXT; v_parent_sha TEXT; v_submission_sha TEXT;
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.one_step_is_separate_login_v1()
       OR p_run IS NULL OR p_parent_run IS NULL OR btrim(p_parent_run)=''
       OR p_parent_bytes IS NULL OR octet_length(p_parent_bytes) NOT BETWEEN 1 AND 8388608
       OR p_submission_bytes IS NULL OR octet_length(p_submission_bytes) NOT BETWEEN 1 AND 524288
       OR NOT has_function_privilege(session_user,
           'pipeline.complete_manual_editorial_task_v1(uuid,text,bytea,text,bytea,bytea)','EXECUTE')
       OR has_function_privilege(session_user,
           'pipeline.issue_manual_editorial_task_v1(uuid,text,text,jsonb)','EXECUTE')
       OR has_any_column_privilege(session_user,'pipeline.manual_llm_jobs','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.manual_llm_jobs','UPDATE')
       OR has_table_privilege(session_user,'pipeline.manual_llm_jobs','DELETE')
       OR has_table_privilege(session_user,'pipeline.manual_llm_jobs','TRUNCATE')
       OR has_any_column_privilege(session_user,'pipeline.operation_dag_business_runs_v1','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.operation_dag_run_governance_v2','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.operation_dag_one_step_request_grants_v1','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.operation_dag_one_step_request_approvals_v1','INSERT')
    THEN
        RAISE EXCEPTION 'manual editorial read principal or bounds denied' USING ERRCODE='AV001';
    END IF;
    v_parent:=convert_from(p_parent_bytes,'UTF8')::jsonb;
    v_submission:=convert_from(p_submission_bytes,'UTF8')::jsonb;
    v_parent_sha:=encode(public.digest(p_parent_bytes,'sha256'),'hex');
    v_submission_sha:=encode(public.digest(p_submission_bytes,'sha256'),'hex');

    SELECT * INTO STRICT g FROM pipeline.operation_dag_one_step_request_grants_v1
        WHERE run_id=p_run AND tenant_id=v_tenant
          AND operation_id='editorial.draft.submit_manual' AND operation_revision=1
          AND state='start_confirmed';
    IF g.issued_by=session_user OR g.reserved_by=session_user
       OR (g.limits->>'max_effect_dispatches')::numeric<>1
       OR (g.limits->>'max_provider_requests')::numeric<>0
       OR (g.limits->>'max_charge_minor_units')::numeric<>0
       OR octet_length(p_submission_bytes)>(g.limits->>'max_admitted_source_bytes')::numeric
       OR NOT pipeline.operation_dag_governance_matches_v2(
           p_run,v_tenant,g.context_key,g.parent_workflow_id,p_parent_run,
           g.plan_hash,v_parent_sha,FALSE)
       OR EXISTS (SELECT 1 FROM pipeline.operation_dag_run_governance_v2 h
           WHERE h.parent_workflow_run_id=p_parent_run AND h.issued_by=session_user)
    THEN
        RAISE EXCEPTION 'manual editorial read grant or History denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO approval FROM pipeline.operation_dag_one_step_request_approvals_v1
        WHERE authorization_event_id=g.authorization_event_id;
    IF NOT FOUND OR approval.approved_by=session_user
       OR approval.expected_start IS DISTINCT FROM g.expected_start
       OR approval.limits IS DISTINCT FROM g.limits
       OR v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR v_submission #> '{scope}' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR jsonb_array_length(v_parent #> '{plan,nodes}') IS DISTINCT FROM 1
       OR v_parent #> '{plan,allowed_effects}' IS DISTINCT FROM '["pg.editorial.manual_submission"]'::jsonb
    THEN
        RAISE EXCEPTION 'manual editorial read approval or plan denied' USING ERRCODE='AV001';
    END IF;
    v_node:=v_parent #> '{plan,nodes,0}';
    v_instance:=v_node->>'instance';
    v_artifact:=v_node #>> '{inputs,input,artifact}';
    v_input:=v_parent->'admitted'->v_artifact;
    IF v_instance IS NULL OR v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM '{"id":"editorial.draft.submit_manual","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["pg.editorial.manual_submission"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('input',
           jsonb_build_object('source','external','artifact',v_artifact))
       OR (SELECT count(*) FROM jsonb_object_keys(v_parent->'admitted'))<>1
       OR (SELECT count(*) FROM jsonb_object_keys(v_parent->'owner_commands'))<>1
       OR v_parent->'owner_commands'->v_instance->>'owner' IS DISTINCT FROM 'postgres_store'
       OR v_parent->'owner_commands'->v_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->v_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_input->'schema' IS DISTINCT FROM '{"id":"editorial.manual_submission","revision":1}'::jsonb
       OR v_input->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))<>1
       OR (g.expected_start->'source_payload_hashes'->>v_artifact) IS NULL
       OR (g.expected_start->'command_hashes'->>v_instance) IS NULL
       OR v_input->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
           SELECT get_byte(p_submission_bytes,i) FROM generate_series(0,octet_length(p_submission_bytes)-1) i))
    THEN
        RAISE EXCEPTION 'manual editorial read exact input denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO task FROM pipeline.manual_llm_jobs
        WHERE task_id=v_submission->>'task_id' AND tenant_id=v_tenant
          AND operation='editorial_draft_native';
    IF NOT FOUND OR task.native_run_id=p_run
       OR task.native_context_key IS DISTINCT FROM g.context_key
       OR task.native_issued_by=session_user
       OR task.input_sha256 IS DISTINCT FROM v_submission->>'input_sha256'
       OR task.input_sha256 IS DISTINCT FROM encode(public.digest(task.input_json::text,'sha256'),'hex')
       OR octet_length(task.input_json::text) NOT BETWEEN 1 AND 524288
    THEN
        RAISE EXCEPTION 'manual editorial read task identity denied' USING ERRCODE='AV001';
    END IF;
    IF task.job_status='completed' THEN
        IF task.native_submission_run_id IS DISTINCT FROM p_run
           OR task.native_grant_request_id IS DISTINCT FROM g.request_id
           OR task.native_parent_workflow_run_id IS DISTINCT FROM p_parent_run
           OR task.native_submission_sha256 IS DISTINCT FROM v_submission_sha THEN
            RAISE EXCEPTION 'manual editorial read receipt conflict' USING ERRCODE='AV001';
        END IF;
    ELSE
        SELECT * INTO origin FROM pipeline.operation_dag_business_runs_v1
            WHERE run_id=task.native_run_id;
        IF NOT FOUND OR origin.tenant_id IS DISTINCT FROM v_tenant
           OR origin.context_key IS DISTINCT FROM g.context_key
           OR origin.revoked_at IS NOT NULL OR origin.expires_at<=clock_timestamp()
           OR task.job_status<>'pending'
           OR g.revoked_at IS NOT NULL OR g.expires_at<=clock_timestamp()
           OR approval.revoked_at IS NOT NULL OR approval.expires_at<=clock_timestamp()
           OR NOT pipeline.operation_dag_governance_matches_v2(
               p_run,v_tenant,g.context_key,g.parent_workflow_id,p_parent_run,
               g.plan_hash,v_parent_sha,TRUE)
        THEN
            RAISE EXCEPTION 'manual editorial read requires active origin and execution' USING ERRCODE='AV001';
        END IF;
    END IF;
    -- The immutable task is read only. The completion transaction rechecks
    -- current authority under its existing locks before performing any write.
    RETURN QUERY SELECT g.request_id,convert_to(task.input_json::text,'UTF8'),
        g.expected_start->'source_payload_hashes'->>v_artifact,
        g.expected_start->'command_hashes'->>v_instance;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_manual_editorial_completion_input_v1(UUID,TEXT,BYTEA,BYTEA) FROM PUBLIC;
COMMIT;
