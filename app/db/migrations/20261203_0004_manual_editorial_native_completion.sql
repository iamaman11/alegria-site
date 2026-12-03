-- Forward-only ED-02 manual completion. Existing approval, grant and
-- authenticated tenant identity; no automatic role grants or owner route.
BEGIN;
SET LOCAL lock_timeout = '5s';

CREATE OR REPLACE FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(
    p_request_id UUID,p_run_id UUID,p_tenant_id TEXT,p_principal_id TEXT,
    p_policy_id TEXT,p_context_key TEXT,p_plan_hash TEXT,p_reservation_nonce UUID
) RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
DECLARE g RECORD; a RECORD; b RECORD; v_now TIMESTAMPTZ;
BEGIN
  IF current_setting('transaction_isolation') <> 'read committed'
     OR NOT pipeline.one_step_is_separate_login_v1()
     OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant_id
     OR p_request_id IS NULL OR p_run_id IS NULL
     OR p_reservation_nonce IS NULL
     OR p_reservation_nonce='00000000-0000-0000-0000-000000000000'::uuid
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_request_grants_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_request_grants_v1','UPDATE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_request_approvals_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_principal_policies_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_principal_policies_v1','UPDATE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_principal_policies_v1','DELETE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_start_principals_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_start_principals_v1','UPDATE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_start_principals_v1','DELETE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_run_governance_v2','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_external_source_attestations_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_business_runs_v1','INSERT') THEN
     RETURN FALSE;
  END IF;
  PERFORM pg_advisory_xact_lock(hashtextextended(
      'operation-dag-business|' || p_run_id::text,0));
  PERFORM pg_advisory_xact_lock(hashtextextended(
      'one-step-request|' || p_request_id::text,0));
  v_now := clock_timestamp();
  SELECT * INTO g FROM pipeline.operation_dag_one_step_request_grants_v1
   WHERE request_id=p_request_id FOR UPDATE;
  IF NOT FOUND OR g.run_id IS DISTINCT FROM p_run_id
     OR g.tenant_id IS DISTINCT FROM p_tenant_id
     OR g.principal_id IS DISTINCT FROM p_principal_id
     OR g.policy_id IS DISTINCT FROM p_policy_id
     OR g.context_key IS DISTINCT FROM p_context_key
     OR g.plan_hash IS DISTINCT FROM p_plan_hash
     OR g.parent_workflow_id IS DISTINCT FROM
          'alegria-operation-dag-v2-' || p_run_id::text
     OR g.state<>'unclaimed' OR g.revoked_at IS NOT NULL
     OR g.issued_at>v_now OR g.expires_at<=v_now + interval '90 seconds'
     OR g.issued_by=session_user THEN RETURN FALSE; END IF;
  SELECT * INTO a FROM pipeline.operation_dag_one_step_request_approvals_v1
   WHERE authorization_event_id=g.authorization_event_id;
  IF NOT FOUND OR a.request_id IS DISTINCT FROM p_request_id
     OR a.run_id IS DISTINCT FROM p_run_id OR a.tenant_id IS DISTINCT FROM p_tenant_id
     OR a.principal_id IS DISTINCT FROM p_principal_id
     OR a.policy_id IS DISTINCT FROM p_policy_id
     OR a.context_key IS DISTINCT FROM p_context_key
     OR a.plan_hash IS DISTINCT FROM p_plan_hash
     OR a.expected_start IS DISTINCT FROM g.expected_start
     OR a.limits IS DISTINCT FROM g.limits
     OR a.revoked_at IS NOT NULL OR a.expires_at<=v_now + interval '90 seconds'
     OR a.approved_by=session_user THEN RETURN FALSE; END IF;
  SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1
   WHERE run_id=p_run_id;
  IF NOT FOUND OR b.tenant_id IS DISTINCT FROM p_tenant_id
     OR b.context_key IS DISTINCT FROM p_context_key
     OR b.plan_hash IS DISTINCT FROM p_plan_hash
     OR b.parent_workflow_id IS DISTINCT FROM g.parent_workflow_id
     OR b.revoked_at IS NOT NULL OR b.expires_at<=v_now + interval '90 seconds'
     OR b.issued_by=session_user
     OR NOT EXISTS (SELECT 1 FROM pipeline.tenant_context_ownership o
              WHERE o.tenant_id=p_tenant_id AND o.context_key=p_context_key) THEN
     RETURN FALSE;
  END IF;
  -- The Start LOGIN's own independently provisioned identity + ceiling,
  -- not a principal copied from the client's locator or the grant itself.
  IF NOT EXISTS (
      SELECT 1 FROM pipeline.operation_dag_one_step_start_principals_v1 sp
       WHERE sp.role_name=session_user AND sp.context_key=p_context_key
         AND sp.tenant_id=p_tenant_id AND sp.principal_id=p_principal_id
         AND sp.policy_id=p_policy_id
         AND pipeline.one_step_limits_within_v1(g.limits,sp.max_limits)
  ) THEN RETURN FALSE; END IF;
  -- An approved zero-effect *pure calculation* may consume one exact-hash
  -- user-supplied DTO without claiming authenticated source provenance. Both
  -- independent SQL roles already bound the exact command, payload hash,
  -- operation, tenant, user and one-use budget. This exception is strictly
  -- enumerated: never admit a provider/effect, a future revision, a multi-
  -- source request or a nonzero budget through the pure-input path.
  -- Manual editorial input is an approved answer, not captured HTML.
  -- One exact approved input, one PG dispatch, no provider or charge.
  -- The effect owner still has to attest History and the stored task.
  IF NOT (
      g.operation_revision=1
      AND g.operation_id IN (
          'seo_steps.extract_procedural_rules',
          'seo_steps.normalize_serp_queries',
          'seo_steps.build_seo_opportunities',
          'truth.judge_completeness',
          'truth.detect_contradictions',
          'semantic.entity_spans'
      )
      AND (g.limits->>'max_effect_dispatches')::numeric=0
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
  ) AND NOT (
      g.operation_revision=1
      AND g.operation_id='editorial.draft.submit_manual'
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
  ) AND EXISTS (SELECT 1 FROM jsonb_each_text(g.expected_start->'source_payload_hashes') src
       WHERE NOT EXISTS (
         SELECT 1 FROM pipeline.operation_dag_external_source_attestations_v1 att
          WHERE att.run_id=p_run_id AND att.tenant_id=p_tenant_id
            AND att.context_key=p_context_key AND att.plan_hash=p_plan_hash
            AND att.artifact_id=src.key AND att.payload_hash=src.value
            AND att.revoked_at IS NULL AND att.expires_at>v_now + interval '90 seconds'
       )) THEN RETURN FALSE; END IF;
  UPDATE pipeline.operation_dag_one_step_request_grants_v1
    SET state='reserved', reservation_nonce=p_reservation_nonce,
        reserved_by=session_user,reserved_at=v_now
    WHERE request_id=p_request_id AND state='unclaimed';
  RETURN FOUND;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(
    UUID,UUID,TEXT,TEXT,TEXT,TEXT,TEXT,UUID) FROM PUBLIC;


ALTER TABLE pipeline.manual_llm_jobs
    ADD COLUMN native_submission_run_id UUID REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    ADD COLUMN native_grant_request_id UUID UNIQUE REFERENCES pipeline.operation_dag_one_step_request_grants_v1(request_id),
    ADD COLUMN native_parent_workflow_run_id TEXT,
    ADD COLUMN native_dispatch_key TEXT,
    ADD COLUMN native_submission_sha256 TEXT,
    ADD COLUMN native_result_bytes BYTEA,
    ADD COLUMN native_result_sha256 TEXT,
    ADD COLUMN native_completed_by NAME,
    ADD CONSTRAINT manual_editorial_native_completion_v1 CHECK (
        ((operation<>'editorial_draft_native' OR job_status<>'completed')
        AND num_nonnulls(native_submission_run_id,native_grant_request_id,
            native_parent_workflow_run_id,native_dispatch_key,native_submission_sha256,
            native_result_bytes,native_result_sha256,native_completed_by)=0)
        OR
        (operation='editorial_draft_native' AND job_status='completed'
         AND num_nonnulls(native_submission_run_id,native_grant_request_id,
            native_parent_workflow_run_id,native_dispatch_key,native_submission_sha256,
            native_result_bytes,native_result_sha256,native_completed_by)=8
         AND native_submission_run_id<>native_run_id
         AND length(native_parent_workflow_run_id)>0
         AND native_dispatch_key ~ '^[0-9a-f]{64}$'
         AND native_submission_sha256 ~ '^[0-9a-f]{64}$'
         AND octet_length(native_result_bytes) BETWEEN 1 AND 524288
         AND native_result_sha256=encode(public.digest(native_result_bytes,'sha256'),'hex')
         AND output_json=convert_from(native_result_bytes,'UTF8')::jsonb)
    );

CREATE OR REPLACE FUNCTION pipeline.guard_manual_editorial_native_task_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF TG_OP='DELETE' THEN
        IF OLD.operation='editorial_draft_native' THEN
            RAISE EXCEPTION 'native editorial task cannot be deleted' USING ERRCODE='AV001';
        END IF;
        RETURN OLD;
    END IF;
    IF TG_OP='UPDATE' THEN
        IF OLD.operation='editorial_draft_native' OR NEW.operation='editorial_draft_native' THEN
            IF OLD.operation<>'editorial_draft_native'
               OR OLD.job_status<>'pending' OR NEW.job_status<>'completed'
               OR current_user=session_user
               OR current_user<>(SELECT pg_get_userbyid(relowner)
                   FROM pg_class WHERE oid='pipeline.manual_llm_jobs'::regclass)
               OR pipeline.current_session_tenant_v1() IS DISTINCT FROM OLD.tenant_id
               OR NEW.native_completed_by IS DISTINCT FROM session_user
               OR (to_jsonb(NEW)-ARRAY['job_status','response_json','output_json',
                    'model_key','updated_at','native_submission_run_id','native_grant_request_id',
                    'native_parent_workflow_run_id','native_dispatch_key',
                    'native_submission_sha256','native_result_bytes','native_result_sha256',
                    'native_completed_by']) IS DISTINCT FROM
                  (to_jsonb(OLD)-ARRAY['job_status','response_json','output_json',
                    'model_key','updated_at','native_submission_run_id','native_grant_request_id',
                    'native_parent_workflow_run_id','native_dispatch_key',
                    'native_submission_sha256','native_result_bytes','native_result_sha256',
                    'native_completed_by'])
            THEN
                RAISE EXCEPTION 'native editorial task mutation requires admitted owner'
                    USING ERRCODE='AV001';
            END IF;
        END IF;
        RETURN NEW;
    END IF;
    IF NEW.operation='editorial_draft_native' THEN
        -- Only a restricted LOGIN entering the private issuer function may
        -- create native tasks. The function runs as the schema/table owner.
        IF current_user=session_user
           OR current_user<>(SELECT pg_get_userbyid(relowner)
               FROM pg_class WHERE oid='pipeline.manual_llm_jobs'::regclass)
           OR pipeline.current_session_tenant_v1() IS DISTINCT FROM NEW.tenant_id
           OR NEW.native_issued_by IS DISTINCT FROM session_user
           OR NEW.job_status<>'pending' OR NEW.model_key IS NOT NULL
           OR NEW.input_sha256 IS DISTINCT FROM
                encode(public.digest(NEW.input_json::text,'sha256'),'hex')
           OR NEW.task_id IS DISTINCT FROM encode(public.digest(
                'native_editorial:' || NEW.tenant_id || ':' || NEW.run_id || ':' ||
                NEW.input_sha256,'sha256'),'hex')
        THEN
            RAISE EXCEPTION 'untrusted native editorial task insertion' USING ERRCODE='AV001';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;

-- Restricted transaction. The future owner must independently attest the
-- actual child/ValidateOnly History and typed rendering before calling it.
-- SQL alone cannot establish those facts. No GRANT is provided here.
CREATE FUNCTION pipeline.complete_manual_editorial_task_v1(
    p_grant UUID,p_parent_run TEXT,p_parent_bytes BYTEA,
    p_dispatch_key TEXT,p_submission_bytes BYTEA,p_result_bytes BYTEA)
RETURNS TABLE(result_bytes BYTEA,result_sha256 TEXT)
LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    v_tenant TEXT := pipeline.current_session_tenant_v1();
    g RECORD; approval RECORD; task RECORD; origin RECORD;
    v_parent JSONB; v_node JSONB; v_input JSONB; v_submission JSONB; v_result JSONB;
    v_artifact TEXT; v_instance TEXT; v_task_id TEXT; v_run UUID; v_origin UUID;
    v_lock UUID; v_parent_sha TEXT; v_submission_sha TEXT; v_result_sha TEXT;
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.one_step_is_separate_login_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_grant IS NULL OR p_parent_run IS NULL OR btrim(p_parent_run)=''
       OR p_dispatch_key IS NULL OR p_dispatch_key !~ '^[0-9a-f]{64}$'
       OR p_parent_bytes IS NULL OR octet_length(p_parent_bytes) NOT BETWEEN 1 AND 8388608
       OR p_submission_bytes IS NULL OR octet_length(p_submission_bytes) NOT BETWEEN 1 AND 524288
       OR p_result_bytes IS NULL OR octet_length(p_result_bytes) NOT BETWEEN 1 AND 524288
       OR has_any_column_privilege(session_user,'pipeline.manual_llm_jobs','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.manual_llm_jobs','UPDATE')
       OR has_table_privilege(session_user,'pipeline.manual_llm_jobs','DELETE')
       OR has_table_privilege(session_user,'pipeline.manual_llm_jobs','TRUNCATE')
       OR has_any_column_privilege(session_user,'pipeline.operation_dag_business_runs_v1','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.operation_dag_run_governance_v2','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.operation_dag_one_step_request_grants_v1','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.operation_dag_one_step_request_approvals_v1','INSERT')
       OR has_function_privilege(session_user,
           'pipeline.issue_manual_editorial_task_v1(uuid,text,text,jsonb)','EXECUTE')
    THEN
        RAISE EXCEPTION 'manual editorial completion principal or bounds denied' USING ERRCODE='AV001';
    END IF;
    v_parent:=convert_from(p_parent_bytes,'UTF8')::jsonb;
    v_submission:=convert_from(p_submission_bytes,'UTF8')::jsonb;
    v_result:=convert_from(p_result_bytes,'UTF8')::jsonb;
    v_parent_sha:=encode(public.digest(p_parent_bytes,'sha256'),'hex');
    v_submission_sha:=encode(public.digest(p_submission_bytes,'sha256'),'hex');
    v_result_sha:=encode(public.digest(p_result_bytes,'sha256'),'hex');
    v_task_id:=v_submission->>'task_id';
    IF v_task_id IS NULL OR v_task_id !~ '^[0-9a-f]{64}$'
       OR v_submission #>> '{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(length(v_submission->>'model'),0) NOT BETWEEN 1 AND 128
       OR jsonb_typeof(v_submission->'response') IS DISTINCT FROM 'object'
       OR jsonb_typeof(v_result) IS DISTINCT FROM 'object'
    THEN
        RAISE EXCEPTION 'manual editorial submission envelope denied' USING ERRCODE='AV001';
    END IF;
    SELECT run_id INTO v_run FROM pipeline.operation_dag_one_step_request_grants_v1
        WHERE request_id=p_grant AND tenant_id=v_tenant;
    SELECT native_run_id INTO v_origin FROM pipeline.manual_llm_jobs
        WHERE task_id=v_task_id AND tenant_id=v_tenant AND operation='editorial_draft_native';
    IF v_run IS NULL OR v_origin IS NULL OR v_run=v_origin
       OR v_submission #>> '{scope,run_id}' IS DISTINCT FROM v_run::text THEN
        RAISE EXCEPTION 'manual task origin and independent submission scope denied' USING ERRCODE='AV001';
    END IF;
    FOR v_lock IN SELECT id FROM unnest(ARRAY[v_run,v_origin]) AS x(id) ORDER BY id LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||v_lock::text,0));
    END LOOP;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||v_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('one-step-request|'||p_grant::text,0));
    SELECT * INTO g FROM pipeline.operation_dag_one_step_request_grants_v1
        WHERE request_id=p_grant FOR SHARE;
    IF NOT FOUND OR g.run_id IS DISTINCT FROM v_run OR g.tenant_id IS DISTINCT FROM v_tenant
       OR g.operation_id<>'editorial.draft.submit_manual' OR g.operation_revision<>1
       OR g.state<>'start_confirmed' OR g.issued_by=session_user OR g.reserved_by=session_user
       OR (g.limits->>'max_effect_dispatches')::numeric<>1
       OR (g.limits->>'max_provider_requests')::numeric<>0
       OR (g.limits->>'max_charge_minor_units')::numeric<>0
       OR octet_length(p_submission_bytes)>(g.limits->>'max_admitted_source_bytes')::numeric
       OR NOT pipeline.operation_dag_governance_matches_v2(
           v_run,v_tenant,g.context_key,g.parent_workflow_id,p_parent_run,
           g.plan_hash,v_parent_sha,FALSE)
       OR EXISTS (SELECT 1 FROM pipeline.operation_dag_run_governance_v2 h
           WHERE h.parent_workflow_run_id=p_parent_run AND h.issued_by=session_user)
    THEN
        RAISE EXCEPTION 'manual editorial exact Start grant or parent History denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO approval FROM pipeline.operation_dag_one_step_request_approvals_v1
        WHERE authorization_event_id=g.authorization_event_id FOR SHARE;
    IF NOT FOUND OR approval.approved_by=session_user
       OR approval.expected_start IS DISTINCT FROM g.expected_start
       OR approval.limits IS DISTINCT FROM g.limits THEN
        RAISE EXCEPTION 'manual editorial independent approval denied' USING ERRCODE='AV001';
    END IF;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM v_run::text
       OR jsonb_array_length(v_parent #> '{plan,nodes}') IS DISTINCT FROM 1
       OR v_parent #> '{plan,allowed_effects}' IS DISTINCT FROM '["pg.editorial.manual_submission"]'::jsonb
    THEN
        RAISE EXCEPTION 'manual editorial exact one-node parent denied' USING ERRCODE='AV001';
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
       OR NOT (g.expected_start->'source_payload_hashes' ? v_artifact)
       OR (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))<>1
       OR NOT (g.expected_start->'command_hashes' ? v_instance)
       OR v_input->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
           SELECT get_byte(p_submission_bytes,i) FROM generate_series(0,octet_length(p_submission_bytes)-1) i))
    THEN
        RAISE EXCEPTION 'manual editorial input differs from independently attested parent bytes' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO task FROM pipeline.manual_llm_jobs
        WHERE task_id=v_task_id AND tenant_id=v_tenant AND operation='editorial_draft_native' FOR UPDATE;
    IF NOT FOUND OR task.native_run_id IS DISTINCT FROM v_origin
       OR task.native_context_key IS DISTINCT FROM g.context_key
       OR task.native_issued_by=session_user
       OR task.input_sha256 IS DISTINCT FROM v_submission->>'input_sha256'
       OR task.input_sha256 IS DISTINCT FROM encode(public.digest(task.input_json::text,'sha256'),'hex')
       OR v_result->>'page_node_key' IS DISTINCT FROM task.input_json #>> '{request,editorial_brief,page_node_key}'
       OR coalesce(length(v_result->>'draft_key'),0)=0
       OR jsonb_typeof(v_result->'draft') IS DISTINCT FROM 'object'
    THEN
        RAISE EXCEPTION 'manual editorial task identity or result denied' USING ERRCODE='AV001';
    END IF;
    IF task.job_status='completed' THEN
        IF task.native_submission_run_id IS DISTINCT FROM v_run
           OR task.native_grant_request_id IS DISTINCT FROM p_grant
           OR task.native_parent_workflow_run_id IS DISTINCT FROM p_parent_run
           OR task.native_dispatch_key IS DISTINCT FROM p_dispatch_key
           OR task.native_submission_sha256 IS DISTINCT FROM v_submission_sha
           OR task.native_result_bytes IS DISTINCT FROM p_result_bytes
           OR task.native_result_sha256 IS DISTINCT FROM v_result_sha
           OR task.response_json IS DISTINCT FROM v_submission->'response'
           OR task.model_key IS DISTINCT FROM v_submission->>'model' THEN
            RAISE EXCEPTION 'manual editorial completion receipt conflict' USING ERRCODE='AV001';
        END IF;
        RETURN QUERY SELECT task.native_result_bytes,task.native_result_sha256;
        RETURN;
    END IF;
    SELECT * INTO origin FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=v_origin;
    IF NOT FOUND OR origin.tenant_id IS DISTINCT FROM v_tenant
       OR origin.context_key IS DISTINCT FROM g.context_key
       OR origin.revoked_at IS NOT NULL OR origin.expires_at<=clock_timestamp()
       OR task.job_status<>'pending'
       OR g.revoked_at IS NOT NULL OR g.expires_at<=clock_timestamp()
       OR approval.revoked_at IS NOT NULL OR approval.expires_at<=clock_timestamp()
       OR NOT pipeline.operation_dag_governance_matches_v2(
           v_run,v_tenant,g.context_key,g.parent_workflow_id,p_parent_run,
           g.plan_hash,v_parent_sha,TRUE)
    THEN
        RAISE EXCEPTION 'manual editorial first completion requires active origin and execution' USING ERRCODE='AV001';
    END IF;
    UPDATE pipeline.manual_llm_jobs
       SET job_status='completed',response_json=v_submission->'response',
           output_json=v_result,model_key=v_submission->>'model',updated_at=clock_timestamp(),
           native_submission_run_id=v_run,native_grant_request_id=p_grant,
           native_parent_workflow_run_id=p_parent_run,native_dispatch_key=p_dispatch_key,
           native_submission_sha256=v_submission_sha,native_result_bytes=p_result_bytes,
           native_result_sha256=v_result_sha,native_completed_by=session_user
       WHERE task_id=v_task_id AND tenant_id=v_tenant AND job_status='pending';
    IF NOT FOUND THEN
        RAISE EXCEPTION 'manual editorial completion lost pending row' USING ERRCODE='AV001';
    END IF;
    RETURN QUERY SELECT p_result_bytes,v_result_sha;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.complete_manual_editorial_task_v1(UUID,TEXT,BYTEA,TEXT,BYTEA,BYTEA) FROM PUBLIC;
COMMENT ON FUNCTION pipeline.complete_manual_editorial_task_v1(UUID,TEXT,BYTEA,TEXT,BYTEA,BYTEA) IS
    'Restricted SQL transaction; independent child History and typed rendering remain owner prerequisites; no automatic grants';
COMMIT;
