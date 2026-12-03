-- Restricted native ED-02 owner read boundary. No send permit is ever
-- exposed by reads. The worker must attest actual Temporal History and
-- rebuild the exact typed request independently before consuming a permit.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.read_editorial_generation_admission_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_source BYTEA)
RETURNS TABLE(grant_id UUID,source_hash TEXT,command_hash TEXT,prompt_hash TEXT,
    request_body BYTEA,provider TEXT,model TEXT,max_input_tokens BIGINT,max_output_tokens INTEGER,
    input_rate BIGINT,output_rate BIGINT,fixed_charge BIGINT,max_cost BIGINT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE e RECORD;g RECORD;a RECORD;v_parent JSONB;v_sha TEXT;
BEGIN
    IF NOT pipeline.editorial_generation_worker_identity_v1()
       OR NOT has_function_privilege(session_user,
          'pipeline.begin_editorial_generation_v1(uuid,text,text,text,bytea,bytea,bytea,text,text,text)','EXECUTE')
       OR NOT has_function_privilege(session_user,
          'pipeline.confirm_editorial_generation_v1(uuid,uuid,text,bytea,bytea,bigint,integer,bigint)','EXECUTE')
       OR p_run IS NULL OR COALESCE(btrim(p_parent_run),'')=''
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_source IS NULL OR octet_length(p_source) NOT BETWEEN 1 AND 524288 THEN
        RAISE EXCEPTION 'editorial generation read principal or bounds denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO STRICT e FROM pipeline.editorial_generation_admissions_v1 x
        WHERE x.run_id=p_run AND x.tenant_id=pipeline.current_session_tenant_v1();
    SELECT * INTO STRICT g FROM pipeline.operation_dag_one_step_request_grants_v1 x
        WHERE x.request_id=e.grant_id AND x.state='start_confirmed';
    SELECT * INTO STRICT a FROM pipeline.operation_dag_one_step_request_approvals_v1 x
        WHERE x.authorization_event_id=g.authorization_event_id;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    IF e.issued_by=session_user OR g.issued_by=session_user
       OR g.reserved_by=session_user OR a.approved_by=session_user
       OR p_source IS DISTINCT FROM e.source_bytes
       OR NOT pipeline.operation_dag_governance_matches_v2(e.run_id,e.tenant_id,g.context_key,
          g.parent_workflow_id,p_parent_run,g.plan_hash,v_sha,FALSE)
       OR EXISTS (SELECT 1 FROM pipeline.operation_dag_run_governance_v2 h
          WHERE h.parent_workflow_run_id=p_parent_run AND h.issued_by=session_user)
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM e.tenant_id
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM e.run_id::text
       OR v_parent->'admitted'->e.artifact_id->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_source,i) FROM generate_series(0,octet_length(p_source)-1) i))
       OR g.expected_start->'source_payload_hashes'->>e.artifact_id IS DISTINCT FROM e.source_hash
       OR g.expected_start->'command_hashes'->>e.instance_id IS DISTINCT FROM e.command_hash
    THEN RAISE EXCEPTION 'editorial generation read exact authority denied' USING ERRCODE='AV001'; END IF;
    -- The begin transaction rechecks active authority under its locks.
    -- An expired grant may still support exact immutable receipt replay.
    RETURN QUERY SELECT e.grant_id,e.source_hash,e.command_hash,e.prompt_hash,
        e.request_body,e.provider,e.model,e.max_input_tokens,e.max_output_tokens,
        e.input_rate,e.output_rate,e.fixed_charge,e.max_cost;
END;
$$;

CREATE FUNCTION pipeline.read_editorial_generation_receipt_v1(
    p_grant UUID,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT)
RETURNS TABLE(provider_response BYTEA,result_bytes BYTEA,result_sha256 TEXT,
    input_tokens BIGINT,output_tokens INTEGER,actual_cost BIGINT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE e RECORD;t RECORD;
BEGIN
    IF NOT pipeline.editorial_generation_worker_identity_v1()
       OR NOT has_function_privilege(session_user,
          'pipeline.begin_editorial_generation_v1(uuid,text,text,text,bytea,bytea,bytea,text,text,text)','EXECUTE')
       OR NOT has_function_privilege(session_user,
          'pipeline.confirm_editorial_generation_v1(uuid,uuid,text,bytea,bytea,bigint,integer,bigint)','EXECUTE')
       OR p_grant IS NULL OR COALESCE(btrim(p_parent_run),'')=''
       OR COALESCE(btrim(p_child_run),'')='' OR p_dispatch IS NULL THEN
        RAISE EXCEPTION 'editorial generation receipt reader denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO STRICT e FROM pipeline.editorial_generation_admissions_v1 x
        WHERE x.grant_id=p_grant AND x.tenant_id=pipeline.current_session_tenant_v1();
    SELECT * INTO STRICT t FROM pipeline.editorial_generation_attempts_v1 x
        WHERE x.grant_id=p_grant AND x.started_by=session_user
          AND x.parent_run=p_parent_run AND x.child_run=p_child_run AND x.dispatch_key=p_dispatch;
    IF e.issued_by=session_user THEN
        RAISE EXCEPTION 'editorial generation receipt issuer denied' USING ERRCODE='AV001';
    END IF;
    -- No nonce, no direct ledger SELECT, and no fabricated zero usage.
    -- An absent receipt is still UNKNOWN, not permission to resend.
    RETURN QUERY SELECT x.provider_response,x.result_bytes,x.result_sha256,
        x.input_tokens,x.output_tokens,x.actual_cost
        FROM pipeline.editorial_generation_receipts_v1 x WHERE x.grant_id=t.grant_id;
END;
$$;

REVOKE ALL ON FUNCTION pipeline.read_editorial_generation_admission_v1(UUID,TEXT,BYTEA,BYTEA),
    pipeline.read_editorial_generation_receipt_v1(UUID,TEXT,TEXT,TEXT) FROM PUBLIC;
COMMIT;
