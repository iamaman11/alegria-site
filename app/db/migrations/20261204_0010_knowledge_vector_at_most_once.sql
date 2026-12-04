-- Independent native knowledge.vector_candidates.search@1 admission.
-- Reuse the one-step grant, business scope, governance and reservation.
-- The exact query and provider tariff are independently issued, not caller
-- parameters. A committed attempt is never issued again after uncertainty.
-- No deployment roles, credentials or automatic sends are provisioned here.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.knowledge_vector_admissions_v1 (
    grant_id UUID PRIMARY KEY REFERENCES pipeline.operation_dag_one_step_request_grants_v1(request_id),
    run_id UUID NOT NULL UNIQUE REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    tenant_id TEXT NOT NULL,
    instance_id TEXT NOT NULL CHECK (length(instance_id) BETWEEN 1 AND 128),
    artifact_id TEXT NOT NULL CHECK (length(artifact_id) BETWEEN 1 AND 128),
    source_hash TEXT NOT NULL CHECK (source_hash ~ '^[0-9a-f]{64}$'),
    command_hash TEXT NOT NULL CHECK (command_hash ~ '^[0-9a-f]{64}$'),
    source_bytes BYTEA NOT NULL CHECK (octet_length(source_bytes) BETWEEN 1 AND 524288),
    collection TEXT NOT NULL CHECK (length(collection) BETWEEN 1 AND 128 AND collection=btrim(collection)),
    embedding_model TEXT NOT NULL CHECK (length(embedding_model) BETWEEN 1 AND 128 AND embedding_model=btrim(embedding_model)),
    rerank_model TEXT NOT NULL CHECK (length(rerank_model) BETWEEN 1 AND 128 AND rerank_model=btrim(rerank_model)),
    text_count INTEGER NOT NULL CHECK (text_count BETWEEN 1 AND 32),
    embedding_token_limit BIGINT NOT NULL CHECK (embedding_token_limit BETWEEN 1 AND 10000000),
    rerank_token_limit BIGINT NOT NULL CHECK (rerank_token_limit BETWEEN 1 AND 10000000),
    embedding_rate BIGINT NOT NULL CHECK (embedding_rate BETWEEN 1 AND 1000000000),
    rerank_rate BIGINT NOT NULL CHECK (rerank_rate BETWEEN 1 AND 1000000000),
    max_cost BIGINT NOT NULL CHECK (max_cost BETWEEN 1 AND 10000000),
    issued_by NAME NOT NULL DEFAULT session_user,
    issued_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    expires_at TIMESTAMPTZ NOT NULL,
    revoked_at TIMESTAMPTZ,
    CHECK (expires_at>issued_at AND expires_at<=issued_at+interval '10 minutes'),
    CHECK (max_cost=text_count*(ceil(embedding_token_limit::numeric*embedding_rate/1000000)
        +ceil(rerank_token_limit::numeric*rerank_rate/1000000)))
);

CREATE TABLE pipeline.knowledge_vector_attempts_v1 (
    grant_id UUID PRIMARY KEY REFERENCES pipeline.knowledge_vector_admissions_v1(grant_id),
    dispatch_key TEXT NOT NULL UNIQUE CHECK (dispatch_key ~ '^[0-9a-f]{64}$'),
    parent_run TEXT NOT NULL CHECK (btrim(parent_run)<>''),
    child_run TEXT NOT NULL CHECK (btrim(child_run)<>''),
    send_nonce UUID NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    started_by NAME NOT NULL DEFAULT session_user,
    started_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE pipeline.knowledge_vector_receipts_v1 (
    grant_id UUID PRIMARY KEY REFERENCES pipeline.knowledge_vector_attempts_v1(grant_id),
    result_bytes BYTEA NOT NULL CHECK (octet_length(result_bytes) BETWEEN 1 AND 524288),
    embedding_call_tokens BIGINT[] NOT NULL,
    rerank_call_tokens BIGINT[] NOT NULL,
    actual_cost BIGINT NOT NULL CHECK (actual_cost>0),
    result_sha256 TEXT GENERATED ALWAYS AS (encode(public.digest(result_bytes,'sha256'),'hex')) STORED,
    committed_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

REVOKE ALL ON pipeline.knowledge_vector_admissions_v1,pipeline.knowledge_vector_attempts_v1,
    pipeline.knowledge_vector_receipts_v1 FROM PUBLIC;

CREATE FUNCTION pipeline.knowledge_vector_worker_identity_v1()
RETURNS BOOLEAN LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT pipeline.one_step_is_separate_login_v1()
      AND NOT EXISTS (
        SELECT 1 FROM unnest(ARRAY[
          'pipeline.knowledge_vector_admissions_v1',
          'pipeline.knowledge_vector_attempts_v1',
          'pipeline.knowledge_vector_receipts_v1',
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
      AND NOT EXISTS (SELECT 1 FROM unnest(ARRAY[
          'pipeline.knowledge_vector_admissions_v1',
          'pipeline.knowledge_vector_attempts_v1',
          'pipeline.knowledge_vector_receipts_v1'
        ]) AS t(rel) WHERE has_any_column_privilege(session_user,t.rel,'SELECT'))
$$;

CREATE FUNCTION pipeline.guard_knowledge_vector_admission_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE g RECORD; a RECORD; b RECORD; v_input JSONB;
BEGIN
    IF TG_OP IN ('DELETE','TRUNCATE') THEN
        RAISE EXCEPTION 'knowledge vector admission immutable' USING ERRCODE='AV001';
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
          'pipeline.begin_knowledge_vector_v1(uuid,text,text,text,bytea,bytea,text,text)','EXECUTE')
       OR has_function_privilege(session_user,
          'pipeline.confirm_knowledge_vector_v1(uuid,uuid,text,bytea,bigint[],bigint[],bigint)','EXECUTE')
    THEN RAISE EXCEPTION 'knowledge vector issuer identity denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||NEW.run_id::text,0));
    IF TG_OP='UPDATE' THEN
        IF OLD.revoked_at IS NOT NULL OR NEW.revoked_at IS NULL
           OR (to_jsonb(NEW)-'revoked_at') IS DISTINCT FROM (to_jsonb(OLD)-'revoked_at') THEN
            RAISE EXCEPTION 'knowledge vector only allows issuer revocation' USING ERRCODE='AV001';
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
       OR g.operation_id<>'knowledge.vector_candidates.search' OR g.operation_revision<>1
       OR g.state<>'unclaimed' OR g.revoked_at IS NOT NULL OR a.revoked_at IS NOT NULL
       OR b.revoked_at IS NOT NULL OR g.issued_by=session_user OR a.approved_by=session_user
       OR b.issued_by=session_user OR NEW.revoked_at IS NOT NULL
       OR NEW.expires_at>least(g.expires_at,a.expires_at,b.expires_at)
       OR NEW.expires_at<=NEW.issued_at+interval '90 seconds'
       OR (g.limits->>'max_effect_dispatches')::numeric<>1
       OR (g.limits->>'max_provider_requests')::numeric<2*NEW.text_count
       OR g.limits->>'currency_code'<>'USD'
       OR (g.limits->>'max_charge_minor_units')::numeric*10000<NEW.max_cost
       OR octet_length(NEW.source_bytes)>(g.limits->>'max_admitted_source_bytes')::numeric
       OR (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))<>1
       OR (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))<>1
       OR g.expected_start->'source_payload_hashes'->>NEW.artifact_id IS DISTINCT FROM NEW.source_hash
       OR g.expected_start->'command_hashes'->>NEW.instance_id IS DISTINCT FROM NEW.command_hash
       OR jsonb_typeof(v_input) IS DISTINCT FROM 'object'
       OR (v_input-'texts') IS DISTINCT FROM '{}'::jsonb
       OR jsonb_typeof(v_input->'texts') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_input->'texts') IS DISTINCT FROM NEW.text_count
       OR EXISTS (SELECT 1 FROM jsonb_array_elements(v_input->'texts') t(value)
          WHERE jsonb_typeof(t.value)<>'string' OR btrim(t.value #>> '{}')='')
       OR (SELECT count(DISTINCT value) FROM jsonb_array_elements(v_input->'texts'))<>NEW.text_count
    THEN RAISE EXCEPTION 'knowledge vector independent admission denied' USING ERRCODE='AV001'; END IF;
    RETURN NEW;
END;
$$;

-- The owner reads only a grant pinned by exact immutable parent History.
-- The first send additionally rechecks current authority under its locks.
CREATE FUNCTION pipeline.read_knowledge_vector_admission_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_source BYTEA)
RETURNS TABLE(grant_id UUID,source_hash TEXT,command_hash TEXT,collection TEXT,
    embedding_model TEXT,rerank_model TEXT,text_count INTEGER,
    embedding_token_limit BIGINT,rerank_token_limit BIGINT,embedding_rate BIGINT,
    rerank_rate BIGINT,max_cost BIGINT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE e RECORD;g RECORD;a RECORD;v_parent JSONB;v_sha TEXT;
BEGIN
    IF NOT pipeline.knowledge_vector_worker_identity_v1()
       OR p_run IS NULL OR COALESCE(btrim(p_parent_run),'')=''
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_source IS NULL OR octet_length(p_source) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'knowledge vector read denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO STRICT e FROM pipeline.knowledge_vector_admissions_v1 x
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
    THEN RAISE EXCEPTION 'knowledge vector exact read authority denied' USING ERRCODE='AV001'; END IF;
    RETURN QUERY SELECT e.grant_id,e.source_hash,e.command_hash,e.collection,
        e.embedding_model,e.rerank_model,e.text_count,e.embedding_token_limit,
        e.rerank_token_limit,e.embedding_rate,e.rerank_rate,e.max_cost;
END;
$$;

CREATE FUNCTION pipeline.begin_knowledge_vector_v1(
    p_grant UUID,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT,
    p_parent BYTEA,p_source BYTEA,p_source_hash TEXT,p_command_hash TEXT)
RETURNS TABLE(state TEXT,send_permit UUID,result BYTEA,result_hash TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE e RECORD;g RECORD;a RECORD;attempt RECORD;receipt RECORD;v_parent JSONB;v_node JSONB;v_sha TEXT;v_nonce UUID;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.knowledge_vector_worker_identity_v1()
       OR COALESCE(btrim(p_parent_run),'')='' OR COALESCE(btrim(p_child_run),'')=''
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_source IS NULL OR octet_length(p_source) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'knowledge vector worker denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO STRICT e FROM pipeline.knowledge_vector_admissions_v1 WHERE grant_id=p_grant;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||e.run_id::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||e.run_id::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('one-step-request|'||p_grant::text,0));
    SELECT * INTO STRICT e FROM pipeline.knowledge_vector_admissions_v1 WHERE grant_id=p_grant;
    SELECT * INTO STRICT g FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=p_grant;
    SELECT * INTO STRICT a FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE authorization_event_id=g.authorization_event_id;
    PERFORM pipeline.read_knowledge_vector_admission_v1(e.run_id,p_parent_run,p_parent,p_source);
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_node:=v_parent #> '{plan,nodes,0}';
    v_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    IF p_source_hash IS DISTINCT FROM e.source_hash OR p_command_hash IS DISTINCT FROM e.command_hash
       OR v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR jsonb_array_length(v_parent #> '{plan,nodes}') IS DISTINCT FROM 1
       OR v_parent #> '{plan,allowed_effects}' IS DISTINCT FROM '["knowledge.vector_candidates.search"]'::jsonb
       OR v_node->>'instance' IS DISTINCT FROM e.instance_id
       OR v_node->'operation' IS DISTINCT FROM '{"id":"knowledge.vector_candidates.search","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["knowledge.vector_candidates.search"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('query',jsonb_build_object('source','external','artifact',e.artifact_id))
       OR v_parent->'owner_commands'->e.instance_id->>'owner' IS DISTINCT FROM 'knowledge_vector'
       OR v_parent->'owner_commands'->e.instance_id->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->e.instance_id->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->e.artifact_id->'schema' IS DISTINCT FROM '{"id":"knowledge.candidate_query","revision":1}'::jsonb
       OR v_parent->'admitted'->e.artifact_id->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
    THEN RAISE EXCEPTION 'knowledge vector exact invocation denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO attempt FROM pipeline.knowledge_vector_attempts_v1 WHERE grant_id=p_grant;
    IF FOUND THEN
        IF attempt.dispatch_key<>p_dispatch OR attempt.parent_run<>p_parent_run
           OR attempt.child_run<>p_child_run OR attempt.started_by<>session_user THEN
            RAISE EXCEPTION 'knowledge vector attempt conflict' USING ERRCODE='AV001';
        END IF;
        SELECT * INTO receipt FROM pipeline.knowledge_vector_receipts_v1 WHERE grant_id=p_grant;
        IF FOUND THEN RETURN QUERY SELECT 'confirmed'::text,NULL::uuid,receipt.result_bytes,receipt.result_sha256;
        ELSE RETURN QUERY SELECT 'uncertain'::text,NULL::uuid,NULL::bytea,NULL::text; END IF;
        RETURN;
    END IF;
    IF e.revoked_at IS NOT NULL OR e.expires_at<=clock_timestamp()
       OR g.revoked_at IS NOT NULL OR g.expires_at<=clock_timestamp()
       OR a.revoked_at IS NOT NULL OR a.expires_at<=clock_timestamp()
       OR NOT pipeline.operation_dag_governance_matches_v2(e.run_id,e.tenant_id,g.context_key,
           g.parent_workflow_id,p_parent_run,g.plan_hash,v_sha,TRUE)
    THEN RAISE EXCEPTION 'knowledge vector active authority required' USING ERRCODE='AV001'; END IF;
    INSERT INTO pipeline.knowledge_vector_attempts_v1(grant_id,dispatch_key,parent_run,child_run)
        VALUES(p_grant,p_dispatch,p_parent_run,p_child_run) RETURNING send_nonce INTO v_nonce;
    RETURN QUERY SELECT 'started'::text,v_nonce,NULL::bytea,NULL::text;
END;
$$;

CREATE FUNCTION pipeline.confirm_knowledge_vector_v1(
    p_grant UUID,p_nonce UUID,p_dispatch TEXT,p_result BYTEA,
    p_embedding BIGINT[],p_rerank BIGINT[],p_cost BIGINT)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE e RECORD;attempt RECORD;receipt RECORD;v_cost NUMERIC;v_sha TEXT;v_result JSONB;v_source JSONB;
BEGIN
    IF NOT pipeline.knowledge_vector_worker_identity_v1()
       OR p_nonce IS NULL OR p_dispatch IS NULL OR p_cost IS NULL
       OR p_embedding IS NULL OR p_rerank IS NULL
       OR p_result IS NULL OR octet_length(p_result) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'knowledge vector receipt denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO STRICT e FROM pipeline.knowledge_vector_admissions_v1 WHERE grant_id=p_grant;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||e.run_id::text,0));
    SELECT * INTO STRICT attempt FROM pipeline.knowledge_vector_attempts_v1 WHERE grant_id=p_grant;
    IF e.tenant_id IS DISTINCT FROM pipeline.current_session_tenant_v1()
       OR e.issued_by=session_user OR attempt.started_by<>session_user
       OR attempt.send_nonce<>p_nonce OR attempt.dispatch_key<>p_dispatch
       OR cardinality(p_embedding)<>e.text_count OR cardinality(p_rerank)>e.text_count
       OR EXISTS (SELECT 1 FROM unnest(p_embedding) t(v) WHERE v IS NULL OR v NOT BETWEEN 1 AND e.embedding_token_limit)
       OR EXISTS (SELECT 1 FROM unnest(p_rerank) t(v) WHERE v IS NULL OR v NOT BETWEEN 1 AND e.rerank_token_limit)
    THEN RAISE EXCEPTION 'knowledge vector usage or send permit denied' USING ERRCODE='AV001'; END IF;
    SELECT COALESCE(sum(ceil(v::numeric*e.embedding_rate/1000000)),0)
        + (SELECT COALESCE(sum(ceil(w::numeric*e.rerank_rate/1000000)),0) FROM unnest(p_rerank) r(w))
        INTO v_cost FROM unnest(p_embedding) t(v);
    v_result:=convert_from(p_result,'UTF8')::jsonb;
    v_source:=convert_from(e.source_bytes,'UTF8')::jsonb;
    IF p_cost IS DISTINCT FROM v_cost::bigint OR p_cost>e.max_cost
       OR v_result->>'collection' IS DISTINCT FROM e.collection
       OR v_result->>'embedding_model' IS DISTINCT FROM e.embedding_model
       OR jsonb_array_length(v_result->'groups') IS DISTINCT FROM e.text_count
       OR (SELECT jsonb_agg(g.value->'text' ORDER BY g.ord)
           FROM jsonb_array_elements(v_result->'groups') WITH ORDINALITY g(value,ord))
           IS DISTINCT FROM v_source->'texts'
       OR (SELECT count(*) FROM jsonb_array_elements(v_result->'groups') g(value)
           WHERE g.value->>'ranking'='reranked')<>cardinality(p_rerank)
    THEN RAISE EXCEPTION 'knowledge vector result or cost mismatch' USING ERRCODE='AV001'; END IF;
    SELECT * INTO receipt FROM pipeline.knowledge_vector_receipts_v1 WHERE grant_id=p_grant;
    IF FOUND THEN
        IF receipt.result_bytes IS DISTINCT FROM p_result OR receipt.embedding_call_tokens IS DISTINCT FROM p_embedding
           OR receipt.rerank_call_tokens IS DISTINCT FROM p_rerank OR receipt.actual_cost<>p_cost THEN
            RAISE EXCEPTION 'knowledge vector receipt conflict' USING ERRCODE='AV001';
        END IF;
        RETURN receipt.result_sha256;
    END IF;
    INSERT INTO pipeline.knowledge_vector_receipts_v1(grant_id,result_bytes,embedding_call_tokens,rerank_call_tokens,actual_cost)
       VALUES(p_grant,p_result,p_embedding,p_rerank,p_cost) RETURNING result_sha256 INTO v_sha;
    RETURN v_sha;
END;
$$;

CREATE FUNCTION pipeline.read_knowledge_vector_receipt_v1(
    p_grant UUID,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT)
RETURNS TABLE(result_bytes BYTEA,result_sha256 TEXT,embedding_call_tokens BIGINT[],
    rerank_call_tokens BIGINT[],actual_cost BIGINT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    IF NOT pipeline.knowledge_vector_worker_identity_v1()
    THEN RAISE EXCEPTION 'knowledge vector receipt read denied' USING ERRCODE='AV001'; END IF;
    RETURN QUERY SELECT r.result_bytes,r.result_sha256,r.embedding_call_tokens,r.rerank_call_tokens,r.actual_cost
       FROM pipeline.knowledge_vector_receipts_v1 r
       JOIN pipeline.knowledge_vector_attempts_v1 t USING(grant_id)
       JOIN pipeline.knowledge_vector_admissions_v1 e USING(grant_id)
       WHERE r.grant_id=p_grant AND t.started_by=session_user AND t.parent_run=p_parent_run
         AND t.child_run=p_child_run AND t.dispatch_key=p_dispatch
         AND e.tenant_id=pipeline.current_session_tenant_v1() AND e.issued_by<>session_user;
END;
$$;

REVOKE ALL ON FUNCTION pipeline.knowledge_vector_worker_identity_v1(),
    pipeline.guard_knowledge_vector_admission_v1(),
    pipeline.read_knowledge_vector_admission_v1(UUID,TEXT,BYTEA,BYTEA),
    pipeline.begin_knowledge_vector_v1(UUID,TEXT,TEXT,TEXT,BYTEA,BYTEA,TEXT,TEXT),
    pipeline.confirm_knowledge_vector_v1(UUID,UUID,TEXT,BYTEA,BIGINT[],BIGINT[],BIGINT),
    pipeline.read_knowledge_vector_receipt_v1(UUID,TEXT,TEXT,TEXT) FROM PUBLIC;

CREATE TRIGGER knowledge_vector_admission_guard BEFORE INSERT OR UPDATE OR DELETE
    ON pipeline.knowledge_vector_admissions_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_knowledge_vector_admission_v1();
CREATE TRIGGER knowledge_vector_admission_truncate BEFORE TRUNCATE
    ON pipeline.knowledge_vector_admissions_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_knowledge_vector_admission_v1();
CREATE TRIGGER knowledge_vector_attempt_guard BEFORE INSERT OR UPDATE OR DELETE
    ON pipeline.knowledge_vector_attempts_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_editorial_generation_append_v1();
CREATE TRIGGER knowledge_vector_attempt_truncate BEFORE TRUNCATE
    ON pipeline.knowledge_vector_attempts_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_editorial_generation_append_v1();
CREATE TRIGGER knowledge_vector_receipt_guard BEFORE INSERT OR UPDATE OR DELETE
    ON pipeline.knowledge_vector_receipts_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_editorial_generation_append_v1();
CREATE TRIGGER knowledge_vector_receipt_truncate BEFORE TRUNCATE
    ON pipeline.knowledge_vector_receipts_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_editorial_generation_append_v1();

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
  -- Site planning is a single local mutation with an exact approved DTO,
  -- not an assertion that the user-supplied change set is an observed HTML source.
  IF g.operation_id='planning.site_plan.commit' AND NOT (
      g.operation_revision=1
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'command_hashes'))=1
  ) THEN RETURN FALSE; END IF;
  -- A paid vector search must have its own exact independent tariff grant.
  IF g.operation_id='knowledge.vector_candidates.search' AND NOT (
      g.operation_revision=1
      AND EXISTS (SELECT 1 FROM pipeline.knowledge_vector_admissions_v1 e
          WHERE e.grant_id=g.request_id AND e.run_id=g.run_id AND e.tenant_id=g.tenant_id
            AND e.issued_by<>session_user AND e.revoked_at IS NULL
            AND e.expires_at>v_now+interval '90 seconds'
            AND g.expected_start->'source_payload_hashes'->>e.artifact_id=e.source_hash
            AND g.expected_start->'command_hashes'->>e.instance_id=e.command_hash)
  ) THEN RETURN FALSE; END IF;
  -- A reviewer vote must never fall back to the generic source-attestation path.
  IF g.operation_id='truth.review.submit' AND NOT (
      g.operation_revision=1 AND g.policy_id='truth-reviewer-v1'
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=2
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
      -- A human vote is an independently approved pair of exact DTOs,
      -- not an assertion that either DTO is an observed raw source.
      g.operation_revision=1
      AND g.operation_id='truth.review.submit'
      AND g.policy_id='truth-reviewer-v1'
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=2
  ) AND NOT (
      g.operation_revision=1 AND g.operation_id='editorial.draft.generate'
      AND EXISTS (SELECT 1 FROM pipeline.editorial_generation_admissions_v1 e
          WHERE e.grant_id=g.request_id AND e.run_id=g.run_id AND e.tenant_id=g.tenant_id
            AND e.issued_by<>session_user AND e.revoked_at IS NULL
            AND e.expires_at>v_now+interval '90 seconds'
            AND g.expected_start->'source_payload_hashes'->>e.artifact_id=e.source_hash
            AND g.expected_start->'command_hashes'->>e.instance_id=e.command_hash)
  ) AND NOT (
      g.operation_revision=1 AND g.operation_id='knowledge.vector_candidates.search'
      AND EXISTS (SELECT 1 FROM pipeline.knowledge_vector_admissions_v1 e
          WHERE e.grant_id=g.request_id AND e.run_id=g.run_id AND e.tenant_id=g.tenant_id
            AND e.issued_by<>session_user AND e.revoked_at IS NULL
            AND e.expires_at>v_now+interval '90 seconds'
            AND g.expected_start->'source_payload_hashes'->>e.artifact_id=e.source_hash
            AND g.expected_start->'command_hashes'->>e.instance_id=e.command_hash)
  ) AND NOT (
      g.operation_id='planning.site_plan.commit' AND g.operation_revision=1
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'command_hashes'))=1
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
