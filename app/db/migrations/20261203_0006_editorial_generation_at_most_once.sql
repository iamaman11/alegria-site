-- Native ED-02 paid generation: independent, exact pre-admission and
-- one committed send permit. A crash/timeout after preclaim is UNKNOWN;
-- no automatic re-send, fallback, credentials, routes or GRANTs.
-- The independently authenticated admission issuer must verify the actual
-- Truth snapshot, support/link identities, provider tariff and billable
-- token upper bound. SQL does not authenticate a caller's evidence or
-- provider response. The future worker must corroborate actual Child
-- History and sealed BLAKE3 hashes before calling these functions.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.editorial_generation_admissions_v1 (
    grant_id UUID PRIMARY KEY REFERENCES pipeline.operation_dag_one_step_request_grants_v1(request_id),
    run_id UUID NOT NULL UNIQUE REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    tenant_id TEXT NOT NULL,
    instance_id TEXT NOT NULL CHECK (length(instance_id) BETWEEN 1 AND 128),
    artifact_id TEXT NOT NULL CHECK (length(artifact_id) BETWEEN 1 AND 128),
    source_hash TEXT NOT NULL CHECK (source_hash ~ '^[0-9a-f]{64}$'),
    command_hash TEXT NOT NULL CHECK (command_hash ~ '^[0-9a-f]{64}$'),
    source_bytes BYTEA NOT NULL CHECK (octet_length(source_bytes) BETWEEN 1 AND 524288),
    request_body BYTEA NOT NULL CHECK (octet_length(request_body) BETWEEN 1 AND 1048576),
    prompt_hash TEXT NOT NULL CHECK (prompt_hash ~ '^[0-9a-f]{64}$'),
    provider TEXT NOT NULL CHECK (provider IN ('openai','anthropic','vertex_gemini','gemini','local_compatible')),
    model TEXT NOT NULL CHECK (length(model) BETWEEN 1 AND 128),
    max_input_tokens BIGINT NOT NULL CHECK (max_input_tokens BETWEEN 1 AND 10000000),
    max_output_tokens INTEGER NOT NULL CHECK (max_output_tokens BETWEEN 1 AND 16384),
    input_rate BIGINT NOT NULL CHECK (input_rate BETWEEN 0 AND 1000000000),
    output_rate BIGINT NOT NULL CHECK (output_rate BETWEEN 0 AND 1000000000),
    fixed_charge BIGINT NOT NULL CHECK (fixed_charge BETWEEN 0 AND 10000000),
    max_cost BIGINT NOT NULL CHECK (max_cost BETWEEN 1 AND 10000000),
    issued_by NAME NOT NULL DEFAULT session_user,
    issued_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    expires_at TIMESTAMPTZ NOT NULL,
    revoked_at TIMESTAMPTZ,
    CHECK (expires_at>issued_at AND expires_at<=issued_at+interval '10 minutes'),
    CHECK (ceil(max_input_tokens::numeric*input_rate/1000000)
        +ceil(max_output_tokens::numeric*output_rate/1000000)+fixed_charge=max_cost)
);

CREATE TABLE pipeline.editorial_generation_attempts_v1 (
    grant_id UUID PRIMARY KEY REFERENCES pipeline.editorial_generation_admissions_v1(grant_id),
    dispatch_key TEXT NOT NULL UNIQUE CHECK (dispatch_key ~ '^[0-9a-f]{64}$'),
    parent_run TEXT NOT NULL,
    child_run TEXT NOT NULL,
    send_nonce UUID NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    started_by NAME NOT NULL DEFAULT session_user,
    started_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE pipeline.editorial_generation_receipts_v1 (
    grant_id UUID PRIMARY KEY REFERENCES pipeline.editorial_generation_attempts_v1(grant_id),
    provider_response BYTEA NOT NULL CHECK (octet_length(provider_response) BETWEEN 1 AND 4194304),
    result_bytes BYTEA NOT NULL CHECK (octet_length(result_bytes) BETWEEN 1 AND 524288),
    input_tokens BIGINT NOT NULL CHECK (input_tokens>0),
    output_tokens INTEGER NOT NULL CHECK (output_tokens>=0),
    actual_cost BIGINT NOT NULL CHECK (actual_cost>=0),
    result_sha256 TEXT GENERATED ALWAYS AS (encode(public.digest(result_bytes,'sha256'),'hex')) STORED,
    committed_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

REVOKE ALL ON pipeline.editorial_generation_admissions_v1,
    pipeline.editorial_generation_attempts_v1,pipeline.editorial_generation_receipts_v1 FROM PUBLIC;

CREATE FUNCTION pipeline.editorial_generation_worker_identity_v1()
RETURNS BOOLEAN LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT pipeline.one_step_is_separate_login_v1()
      AND NOT has_any_column_privilege(session_user,'pipeline.editorial_generation_attempts_v1','SELECT')
      AND NOT EXISTS (
        SELECT 1 FROM unnest(ARRAY[
          'pipeline.editorial_generation_admissions_v1',
          'pipeline.editorial_generation_attempts_v1',
          'pipeline.editorial_generation_receipts_v1',
          'pipeline.operation_dag_business_runs_v1',
          'pipeline.operation_dag_run_governance_v2',
          'pipeline.operation_dag_one_step_request_approvals_v1',
          'pipeline.operation_dag_one_step_request_grants_v1',
          'pipeline.operation_dag_external_source_attestations_v1'
        ]) AS t(rel)
        WHERE has_any_column_privilege(session_user,t.rel,'INSERT')
           OR has_any_column_privilege(session_user,t.rel,'UPDATE')
           OR has_table_privilege(session_user,t.rel,'DELETE')
           OR has_table_privilege(session_user,t.rel,'TRUNCATE'))
$$;
REVOKE ALL ON FUNCTION pipeline.editorial_generation_worker_identity_v1() FROM PUBLIC;

CREATE FUNCTION pipeline.guard_editorial_generation_admission_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE g RECORD; a RECORD; b RECORD; v_input JSONB;
BEGIN
    IF TG_OP IN ('DELETE','TRUNCATE') THEN
        RAISE EXCEPTION 'editorial generation admission immutable' USING ERRCODE='AV001';
    END IF;
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.one_step_is_separate_login_v1()
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM NEW.tenant_id
       OR NEW.issued_by<>session_user
       OR has_any_column_privilege(session_user,'pipeline.operation_dag_business_runs_v1','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.operation_dag_run_governance_v2','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.operation_dag_one_step_request_approvals_v1','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.operation_dag_one_step_request_grants_v1','INSERT')
       OR has_function_privilege(session_user,
          'pipeline.begin_editorial_generation_v1(uuid,text,text,text,bytea,bytea,bytea,text,text,text)','EXECUTE')
       OR has_function_privilege(session_user,
          'pipeline.confirm_editorial_generation_v1(uuid,uuid,text,bytea,bytea,bigint,integer,bigint)','EXECUTE')
    THEN
        RAISE EXCEPTION 'editorial generation issuer identity denied' USING ERRCODE='AV001';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||NEW.run_id::text,0));
    IF TG_OP='UPDATE' THEN
        IF OLD.revoked_at IS NOT NULL OR NEW.revoked_at IS NULL
           OR (to_jsonb(NEW)-'revoked_at') IS DISTINCT FROM (to_jsonb(OLD)-'revoked_at') THEN
            RAISE EXCEPTION 'editorial generation only allows issuer revocation' USING ERRCODE='AV001';
        END IF;
        NEW.revoked_at:=clock_timestamp();
        RETURN NEW;
    END IF;
    SELECT * INTO g FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=NEW.grant_id;
    SELECT * INTO a FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE authorization_event_id=g.authorization_event_id;
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=NEW.run_id;
    v_input:=convert_from(NEW.source_bytes,'UTF8')::jsonb;
    NEW.issued_at:=clock_timestamp();
    IF g.request_id IS NULL OR a.authorization_event_id IS NULL OR b.run_id IS NULL
       OR g.run_id IS DISTINCT FROM NEW.run_id OR g.tenant_id IS DISTINCT FROM NEW.tenant_id
       OR g.operation_id<>'editorial.draft.generate' OR g.operation_revision<>1
       OR g.state<>'unclaimed' OR g.revoked_at IS NOT NULL OR a.revoked_at IS NOT NULL
       OR b.revoked_at IS NOT NULL OR g.issued_by=session_user OR a.approved_by=session_user
       OR b.issued_by=session_user OR NEW.revoked_at IS NOT NULL
       OR NEW.expires_at>least(g.expires_at,a.expires_at,b.expires_at)
       OR NEW.expires_at<=NEW.issued_at+interval '90 seconds'
       OR (g.limits->>'max_effect_dispatches')::numeric<>1
       OR (g.limits->>'max_provider_requests')::numeric<>1
       OR g.limits->>'currency_code'<>'USD'
       OR (g.limits->>'max_charge_minor_units')::numeric*10000<NEW.max_cost
       OR octet_length(NEW.source_bytes)>(g.limits->>'max_admitted_source_bytes')::numeric
       OR (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))<>1
       OR (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))<>1
       OR g.expected_start->'source_payload_hashes'->>NEW.artifact_id IS DISTINCT FROM NEW.source_hash
       OR g.expected_start->'command_hashes'->>NEW.instance_id IS DISTINCT FROM NEW.command_hash
       OR v_input #>> '{scope,tenant_id}' IS DISTINCT FROM NEW.tenant_id
       OR v_input #>> '{scope,run_id}' IS DISTINCT FROM NEW.run_id::text
       OR v_input->>'provider' IS DISTINCT FROM NEW.provider
       OR v_input->>'model' IS DISTINCT FROM NEW.model
       OR (v_input->>'max_output_tokens')::numeric IS DISTINCT FROM NEW.max_output_tokens::numeric
       OR COALESCE((v_input->>'max_cost_usd_micros')::numeric,0)<NEW.max_cost
       OR COALESCE(btrim(v_input->>'truth_snapshot_ref'),'')=''
    THEN
        RAISE EXCEPTION 'editorial generation independent quote or grant denied' USING ERRCODE='AV001';
    END IF;
    RETURN NEW;
END;
$$;

CREATE FUNCTION pipeline.guard_editorial_generation_append_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF TG_OP<>'INSERT' OR current_user<>pg_get_userbyid(
         (SELECT relowner FROM pg_class WHERE oid=TG_RELID)) THEN
        RAISE EXCEPTION 'editorial generation ledger append only through owner' USING ERRCODE='AV001';
    END IF;
    RETURN NEW;
END;
$$;

-- A single committed attempt is the only send permission. Existing attempts
-- return UNKNOWN or exact completed bytes, never the send nonce again.
CREATE FUNCTION pipeline.begin_editorial_generation_v1(
    p_grant UUID,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT,
    p_parent BYTEA,p_source BYTEA,p_body BYTEA,p_source_hash TEXT,p_command_hash TEXT,p_prompt_hash TEXT)
RETURNS TABLE(state TEXT,send_permit UUID,result BYTEA,result_hash TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE e RECORD;g RECORD;a RECORD;attempt RECORD;receipt RECORD;v_parent JSONB;v_node JSONB;v_sha TEXT;v_nonce UUID;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.editorial_generation_worker_identity_v1()
       OR COALESCE(btrim(p_parent_run),'')='' OR COALESCE(btrim(p_child_run),'')=''
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608 THEN
        RAISE EXCEPTION 'editorial generation worker denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO e FROM pipeline.editorial_generation_admissions_v1 WHERE grant_id=p_grant;
    IF NOT FOUND THEN RAISE EXCEPTION 'editorial generation admission missing' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||e.run_id::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||e.run_id::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('one-step-request|'||p_grant::text,0));
    SELECT * INTO e FROM pipeline.editorial_generation_admissions_v1 WHERE grant_id=p_grant;
    SELECT * INTO g FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=p_grant;
    SELECT * INTO a FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE authorization_event_id=g.authorization_event_id;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_node:=v_parent #> '{plan,nodes,0}';
    v_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    IF e.tenant_id IS DISTINCT FROM pipeline.current_session_tenant_v1()
       OR e.issued_by=session_user OR g.issued_by=session_user OR g.reserved_by=session_user OR a.approved_by=session_user
       OR p_source IS DISTINCT FROM e.source_bytes OR p_body IS DISTINCT FROM e.request_body
       OR p_source_hash IS DISTINCT FROM e.source_hash OR p_command_hash IS DISTINCT FROM e.command_hash
       OR p_prompt_hash IS DISTINCT FROM e.prompt_hash
       OR g.state<>'start_confirmed'
       OR NOT pipeline.operation_dag_governance_matches_v2(e.run_id,e.tenant_id,g.context_key,
          g.parent_workflow_id,p_parent_run,g.plan_hash,v_sha,FALSE)
       OR EXISTS (SELECT 1 FROM pipeline.operation_dag_run_governance_v2 h
          WHERE h.parent_workflow_run_id=p_parent_run AND h.issued_by=session_user)
       OR v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM e.tenant_id
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM e.run_id::text
       OR jsonb_array_length(v_parent #> '{plan,nodes}') IS DISTINCT FROM 1
       OR v_parent #> '{plan,allowed_effects}' IS DISTINCT FROM '["editorial.provider.generate"]'::jsonb
       OR v_node->>'instance' IS DISTINCT FROM e.instance_id
       OR v_node->'operation' IS DISTINCT FROM '{"id":"editorial.draft.generate","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["editorial.provider.generate"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('input',jsonb_build_object('source','external','artifact',e.artifact_id))
       OR v_parent->'owner_commands'->e.instance_id->>'owner' IS DISTINCT FROM 'editorial_provider'
       OR v_parent->'owner_commands'->e.instance_id->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->e.instance_id->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->e.artifact_id->'schema' IS DISTINCT FROM '{"id":"editorial.generation_request","revision":1}'::jsonb
       OR v_parent->'admitted'->e.artifact_id->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR v_parent->'admitted'->e.artifact_id->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_source,i) FROM generate_series(0,octet_length(p_source)-1) i))
    THEN RAISE EXCEPTION 'editorial generation exact grant/History/request denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO attempt FROM pipeline.editorial_generation_attempts_v1 WHERE grant_id=p_grant;
    IF FOUND THEN
        IF attempt.dispatch_key<>p_dispatch OR attempt.parent_run<>p_parent_run
           OR attempt.child_run<>p_child_run OR attempt.started_by<>session_user THEN
            RAISE EXCEPTION 'editorial generation attempt identity conflict' USING ERRCODE='AV001';
        END IF;
        SELECT * INTO receipt FROM pipeline.editorial_generation_receipts_v1 WHERE grant_id=p_grant;
        IF FOUND THEN RETURN QUERY SELECT 'confirmed'::text,NULL::uuid,receipt.result_bytes,receipt.result_sha256;
        ELSE RETURN QUERY SELECT 'uncertain'::text,NULL::uuid,NULL::bytea,NULL::text; END IF;
        RETURN;
    END IF;
    IF e.revoked_at IS NOT NULL OR e.expires_at<=clock_timestamp()
       OR g.revoked_at IS NOT NULL OR g.expires_at<=clock_timestamp()
       OR a.revoked_at IS NOT NULL OR a.expires_at<=clock_timestamp()
       OR NOT pipeline.operation_dag_governance_matches_v2(e.run_id,e.tenant_id,g.context_key,
           g.parent_workflow_id,p_parent_run,g.plan_hash,v_sha,TRUE)
    THEN RAISE EXCEPTION 'editorial generation first send requires active authority' USING ERRCODE='AV001'; END IF;
    INSERT INTO pipeline.editorial_generation_attempts_v1(grant_id,dispatch_key,parent_run,child_run)
        VALUES(p_grant,p_dispatch,p_parent_run,p_child_run) RETURNING send_nonce INTO v_nonce;
    RETURN QUERY SELECT 'started'::text,v_nonce,NULL::bytea,NULL::text;
END;
$$;

-- Only the original send permit can persist a result. An exact repeated
-- commit is safe even if the acknowledgement was lost; no new send.
CREATE FUNCTION pipeline.confirm_editorial_generation_v1(
    p_grant UUID,p_nonce UUID,p_dispatch TEXT,p_response BYTEA,p_result BYTEA,
    p_input BIGINT,p_output INTEGER,p_cost BIGINT)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE e RECORD;attempt RECORD;receipt RECORD;v_cost NUMERIC;v_sha TEXT;
BEGIN
    IF NOT pipeline.editorial_generation_worker_identity_v1()
       OR p_nonce IS NULL OR p_dispatch IS NULL OR p_input IS NULL OR p_output IS NULL OR p_cost IS NULL
       OR p_response IS NULL OR octet_length(p_response) NOT BETWEEN 1 AND 4194304
       OR p_result IS NULL OR octet_length(p_result) NOT BETWEEN 1 AND 524288 THEN
        RAISE EXCEPTION 'editorial generation receipt denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO e FROM pipeline.editorial_generation_admissions_v1 WHERE grant_id=p_grant;
    IF NOT FOUND THEN RAISE EXCEPTION 'editorial generation admission missing' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||e.run_id::text,0));
    SELECT * INTO attempt FROM pipeline.editorial_generation_attempts_v1 WHERE grant_id=p_grant;
    v_cost:=ceil(p_input::numeric*e.input_rate/1000000)+ceil(p_output::numeric*e.output_rate/1000000)+e.fixed_charge;
    IF NOT FOUND OR e.tenant_id IS DISTINCT FROM pipeline.current_session_tenant_v1()
       OR e.issued_by=session_user OR attempt.started_by<>session_user
       OR attempt.send_nonce<>p_nonce OR attempt.dispatch_key<>p_dispatch
       OR p_input NOT BETWEEN 1 AND e.max_input_tokens OR p_output NOT BETWEEN 0 AND e.max_output_tokens
       OR p_cost IS DISTINCT FROM v_cost::bigint OR p_cost>e.max_cost
    THEN RAISE EXCEPTION 'editorial generation usage or send permit denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO receipt FROM pipeline.editorial_generation_receipts_v1 WHERE grant_id=p_grant;
    IF FOUND THEN
        IF receipt.provider_response IS DISTINCT FROM p_response OR receipt.result_bytes IS DISTINCT FROM p_result
           OR receipt.input_tokens<>p_input OR receipt.output_tokens<>p_output OR receipt.actual_cost<>p_cost THEN
            RAISE EXCEPTION 'editorial generation receipt conflict' USING ERRCODE='AV001';
        END IF;
        RETURN receipt.result_sha256;
    END IF;
    INSERT INTO pipeline.editorial_generation_receipts_v1(grant_id,provider_response,result_bytes,input_tokens,output_tokens,actual_cost)
       VALUES(p_grant,p_response,p_result,p_input,p_output,p_cost) RETURNING result_sha256 INTO v_sha;
    RETURN v_sha;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.begin_editorial_generation_v1(UUID,TEXT,TEXT,TEXT,BYTEA,BYTEA,BYTEA,TEXT,TEXT,TEXT),
    pipeline.confirm_editorial_generation_v1(UUID,UUID,TEXT,BYTEA,BYTEA,BIGINT,INTEGER,BIGINT),
    pipeline.guard_editorial_generation_admission_v1(),pipeline.guard_editorial_generation_append_v1() FROM PUBLIC;

CREATE TRIGGER editorial_generation_admission_guard BEFORE INSERT OR UPDATE OR DELETE
    ON pipeline.editorial_generation_admissions_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_editorial_generation_admission_v1();
CREATE TRIGGER editorial_generation_admission_truncate BEFORE TRUNCATE
    ON pipeline.editorial_generation_admissions_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_editorial_generation_admission_v1();
CREATE TRIGGER editorial_generation_attempt_guard BEFORE INSERT OR UPDATE OR DELETE
    ON pipeline.editorial_generation_attempts_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_editorial_generation_append_v1();
CREATE TRIGGER editorial_generation_attempt_truncate BEFORE TRUNCATE
    ON pipeline.editorial_generation_attempts_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_editorial_generation_append_v1();
CREATE TRIGGER editorial_generation_receipt_guard BEFORE INSERT OR UPDATE OR DELETE
    ON pipeline.editorial_generation_receipts_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_editorial_generation_append_v1();
CREATE TRIGGER editorial_generation_receipt_truncate BEFORE TRUNCATE
    ON pipeline.editorial_generation_receipts_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_editorial_generation_append_v1();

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
  -- Paid generation cannot use the raw-source exception instead of the
  -- dedicated independently issued evidence/quote record.
  IF g.operation_id='editorial.draft.generate' AND NOT (
      g.operation_revision=1 AND g.operation_id='editorial.draft.generate'
      AND EXISTS (SELECT 1 FROM pipeline.editorial_generation_admissions_v1 e
          WHERE e.grant_id=g.request_id AND e.run_id=g.run_id AND e.tenant_id=g.tenant_id
            AND e.issued_by<>session_user AND e.revoked_at IS NULL
            AND e.expires_at>v_now+interval '90 seconds'
            AND g.expected_start->'source_payload_hashes'->>e.artifact_id=e.source_hash
            AND g.expected_start->'command_hashes'->>e.instance_id=e.command_hash)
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
  ) AND NOT (
      g.operation_revision=1 AND g.operation_id='editorial.draft.generate'
      AND EXISTS (SELECT 1 FROM pipeline.editorial_generation_admissions_v1 e
          WHERE e.grant_id=g.request_id AND e.run_id=g.run_id AND e.tenant_id=g.tenant_id
            AND e.issued_by<>session_user AND e.revoked_at IS NULL
            AND e.expires_at>v_now+interval '90 seconds'
            AND g.expected_start->'source_payload_hashes'->>e.artifact_id=e.source_hash
            AND g.expected_start->'command_hashes'->>e.instance_id=e.command_hash)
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

COMMIT;
