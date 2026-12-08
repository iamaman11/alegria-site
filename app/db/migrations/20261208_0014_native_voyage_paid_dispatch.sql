-- Paid semantic effects use the existing installed execution policy.
-- One reservation per exact DAG node, not one user-issued grant per call.
-- No deployment roles, tariffs, credentials or automatic sends here.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE pipeline.site_architect_execution_policies_v1
    ADD COLUMN max_voyage_run_cost_micros BIGINT NOT NULL DEFAULT 0
        CHECK (max_voyage_run_cost_micros BETWEEN 0 AND 100000000);

-- Installation-owned provider tariff, never a caller command parameter.
CREATE TABLE pipeline.site_architect_voyage_tariffs_v1 (
    model TEXT PRIMARY KEY CHECK(model IN
        ('voyage-4-large','voyage-4','voyage-4-lite','voyage-context-4')),
    token_limit BIGINT NOT NULL CHECK(token_limit BETWEEN 1 AND 10000000),
    rate_micros_per_million BIGINT NOT NULL
        CHECK(rate_micros_per_million BETWEEN 1 AND 1000000000),
    enabled BOOLEAN NOT NULL DEFAULT TRUE
);
REVOKE ALL ON pipeline.site_architect_voyage_tariffs_v1 FROM PUBLIC;

-- A durable paid attempt is also its reservation. An uncertain attempt
-- continues to consume its full reservation; it is never sent again.
CREATE TABLE pipeline.knowledge_vector_paid_dispatches_v2 (
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL CHECK(octet_length(instance) BETWEEN 1 AND 128),
    tenant_id TEXT NOT NULL,
    context_key TEXT NOT NULL,
    parent_run TEXT NOT NULL,
    child_run TEXT NOT NULL,
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    parent_sha TEXT NOT NULL CHECK(parent_sha ~ '^[0-9a-f]{64}$'),
    input_sha TEXT NOT NULL CHECK(input_sha ~ '^[0-9a-f]{64}$'),
    operation_id TEXT NOT NULL CHECK(operation_id='knowledge.embeddings.compute'),
    source_prepared BOOLEAN NOT NULL,
    model TEXT NOT NULL REFERENCES pipeline.site_architect_voyage_tariffs_v1(model),
    token_limit BIGINT NOT NULL CHECK(token_limit>0),
    rate_micros_per_million BIGINT NOT NULL CHECK(rate_micros_per_million>0),
    reserved_cost BIGINT NOT NULL CHECK(reserved_cost>=0),
    reused_from_dispatch_key TEXT REFERENCES pipeline.knowledge_vector_paid_dispatches_v2(dispatch_key),
    nonce UUID NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    started_by NAME NOT NULL DEFAULT session_user,
    started_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    result_sha TEXT CHECK(result_sha ~ '^[0-9a-f]{64}$'),
    used_tokens BIGINT,
    actual_cost BIGINT,
    confirmed_at TIMESTAMPTZ,
    PRIMARY KEY(run_id,instance),
    CHECK((reused_from_dispatch_key IS NULL AND reserved_cost>0
           AND reserved_cost=ceil(token_limit::numeric*rate_micros_per_million/1000000))
       OR (reused_from_dispatch_key IS NOT NULL AND reused_from_dispatch_key<>dispatch_key
           AND reserved_cost=0 AND result_sha IS NOT NULL AND actual_cost=0)),

    CHECK((result_sha IS NULL AND used_tokens IS NULL AND actual_cost IS NULL
           AND confirmed_at IS NULL)
       OR (result_sha IS NOT NULL AND used_tokens BETWEEN 1 AND token_limit
           AND ((reused_from_dispatch_key IS NULL
                 AND actual_cost=ceil(used_tokens::numeric*rate_micros_per_million/1000000)
                 AND actual_cost BETWEEN 1 AND reserved_cost)
                OR (reused_from_dispatch_key IS NOT NULL AND actual_cost=0))
           AND confirmed_at IS NOT NULL
           AND used_tokens IS NOT NULL AND actual_cost IS NOT NULL))
);
REVOKE ALL ON pipeline.knowledge_vector_paid_dispatches_v2 FROM PUBLIC;

-- The exact input is independently bound by History; retain only SHA-256.
-- The result lives in Qdrant, addressed by its original dispatch key.
CREATE INDEX knowledge_vector_paid_exact_request_v2
    ON pipeline.knowledge_vector_paid_dispatches_v2
    (tenant_id,context_key,model,input_sha)
    WHERE reused_from_dispatch_key IS NULL;

CREATE FUNCTION pipeline.begin_knowledge_embedding_v2(
    p_run UUID,p_instance TEXT,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT,
    p_parent BYTEA,p_input BYTEA,p_model TEXT,p_can_send BOOLEAN)
RETURNS TABLE(state TEXT,send_permit UUID,result_origin TEXT,result_hash TEXT,
    tokens BIGINT,cost BIGINT,reservation BIGINT,token_ceiling BIGINT,token_rate BIGINT,
    reused_from TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE b pipeline.operation_dag_business_runs_v1%ROWTYPE;
    a pipeline.knowledge_vector_paid_dispatches_v2%ROWTYPE;
    t pipeline.site_architect_voyage_tariffs_v1%ROWTYPE;
    v_scope JSONB;v_sha TEXT;v_input_sha TEXT;v_budget BIGINT;v_reserved BIGINT;v_total NUMERIC;
    v_nonce UUID;v_source_prepared BOOLEAN;v_parent JSONB;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF NOT pipeline.knowledge_vector_worker_identity_v1()
       OR v_tenant IS NULL OR current_setting('transaction_isolation')<>'read committed'
       OR p_run IS NULL OR p_can_send IS NULL
       OR coalesce(octet_length(p_instance),0) NOT BETWEEN 1 AND 128
       OR coalesce(octet_length(p_parent_run),0) NOT BETWEEN 1 AND 128
       OR coalesce(octet_length(p_child_run),0) NOT BETWEEN 1 AND 128
       OR coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$'
       OR coalesce(octet_length(p_parent),0) NOT BETWEEN 1 AND 8388608
       OR coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 524288
       OR has_any_column_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','SELECT')
       OR has_any_column_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','UPDATE')
       OR has_table_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','DELETE')
       OR has_table_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','TRUNCATE')
    THEN RAISE EXCEPTION 'Embedding owner identity denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    SELECT * INTO STRICT b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run;
    v_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    v_input_sha:=encode(public.digest(p_input,'sha256'),'hex');
    IF b.tenant_id IS DISTINCT FROM v_tenant OR b.policy_start_sha256 IS DISTINCT FROM v_sha
       OR b.issued_by=session_user
    THEN RAISE EXCEPTION 'Embedding authorized parent denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO a FROM pipeline.knowledge_vector_paid_dispatches_v2
        WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF a.started_by<>session_user OR a.parent_run<>p_parent_run OR a.child_run<>p_child_run
           OR a.dispatch_key<>p_dispatch OR a.parent_sha<>v_sha OR a.input_sha<>v_input_sha
           OR a.model IS DISTINCT FROM p_model
        THEN RAISE EXCEPTION 'Embedding attempt identity conflict' USING ERRCODE='AV001'; END IF;
        IF a.result_sha IS NULL THEN
            RETURN QUERY SELECT 'uncertain'::text,NULL::uuid,NULL::text,NULL::text,
                NULL::bigint,NULL::bigint,a.reserved_cost,a.token_limit,a.rate_micros_per_million,NULL::text;
        ELSE
            RETURN QUERY SELECT CASE WHEN a.reused_from_dispatch_key IS NULL
                    THEN 'confirmed'::text ELSE 'reused'::text END,
                NULL::uuid,coalesce(a.reused_from_dispatch_key,a.dispatch_key),a.result_sha,a.used_tokens,a.actual_cost,
                a.reserved_cost,a.token_limit,a.rate_micros_per_million,a.reused_from_dispatch_key;
        END IF;
        RETURN;
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,b.context_key,
        'knowledge.embeddings.compute','knowledge_vector','knowledge.embeddings.compute',
        'knowledge.embedding_request');
    -- Only a real PostgreSQL prepare operation attested by the separate
    -- History principal establishes source lineage. External text and source
    -- labels alone never do, even if a provider successfully embeds them.
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    SELECT EXISTS(
        SELECT 1 FROM pipeline.site_architect_produced_inputs_v1 h
        JOIN LATERAL jsonb_array_elements(v_parent#>'{plan,nodes}') producer ON
            producer->>'instance'=h.producer_evidence->>'producer'
        WHERE h.run_id=p_run AND h.instance=p_instance AND h.port='input'
          AND h.tenant_id=v_tenant AND h.context_key=b.context_key
          AND h.parent_run=p_parent_run AND h.parent_sha256=v_sha
          AND h.schema_id='knowledge.embedding_request' AND h.schema_revision=1
          AND h.input_sha256=v_input_sha AND h.recorded_by<>session_user
          AND producer->'operation'='{"id":"evidence.sources.prepare_embeddings","revision":1}'::jsonb
          AND v_parent->'owner_commands'->(producer->>'instance')->>'owner'='postgres_store'
    ) INTO v_source_prepared;
    v_scope:=convert_from(p_input,'UTF8')::jsonb;
    IF v_scope#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_scope#>>'{profile,model}' IS DISTINCT FROM p_model
       OR ('topic|'||(v_scope#>>'{scope,site_key}')||'|'||(v_scope#>>'{scope,topic_key}'))
          IS DISTINCT FROM b.context_key
    THEN RAISE EXCEPTION 'Embedding scope or model denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO t FROM pipeline.site_architect_voyage_tariffs_v1
        WHERE model=p_model AND enabled FOR SHARE;
    IF NOT FOUND
    THEN RAISE EXCEPTION 'Embedding installed tariff mismatch' USING ERRCODE='AV001'; END IF;
    -- Serialize exact requests across runs. A prior uncertain send is not
    -- permission to issue another paid request under a new business run.
    PERFORM pg_advisory_xact_lock(hashtextextended(
        'voyage-embedding|'||jsonb_build_array(v_tenant,b.context_key,p_model,
            v_input_sha)::text,0));
    SELECT * INTO a FROM pipeline.knowledge_vector_paid_dispatches_v2 x
        WHERE x.tenant_id=v_tenant AND x.context_key=b.context_key AND x.model=p_model
          AND x.reused_from_dispatch_key IS NULL
          AND x.input_sha=v_input_sha AND x.confirmed_at IS NOT NULL
        ORDER BY x.confirmed_at,x.dispatch_key LIMIT 1;
    IF FOUND THEN
        INSERT INTO pipeline.knowledge_vector_paid_dispatches_v2(
            run_id,instance,tenant_id,context_key,parent_run,child_run,dispatch_key,parent_sha,
            input_sha,operation_id,source_prepared,model,token_limit,rate_micros_per_million,reserved_cost,
            reused_from_dispatch_key,result_sha,used_tokens,actual_cost,confirmed_at)
        VALUES(p_run,p_instance,v_tenant,b.context_key,p_parent_run,p_child_run,p_dispatch,v_sha,
            v_input_sha,'knowledge.embeddings.compute',v_source_prepared,p_model,a.token_limit,a.rate_micros_per_million,0,
            a.dispatch_key,a.result_sha,a.used_tokens,0,clock_timestamp());
        RETURN QUERY SELECT 'reused'::text,NULL::uuid,coalesce(a.reused_from_dispatch_key,a.dispatch_key),a.result_sha,
            a.used_tokens,0::bigint,0::bigint,a.token_limit,a.rate_micros_per_million,a.dispatch_key;
        RETURN;
    END IF;
    IF EXISTS(SELECT 1 FROM pipeline.knowledge_vector_paid_dispatches_v2 x
        WHERE x.tenant_id=v_tenant AND x.context_key=b.context_key AND x.model=p_model
          AND x.reused_from_dispatch_key IS NULL
          AND x.input_sha=v_input_sha AND x.confirmed_at IS NULL)
    THEN
        RETURN QUERY SELECT 'prior_unconfirmed'::text,NULL::uuid,NULL::text,NULL::text,
            NULL::bigint,NULL::bigint,0::bigint,t.token_limit,t.rate_micros_per_million,NULL::text;
        RETURN;
    END IF;
    IF NOT p_can_send THEN
        RETURN QUERY SELECT 'transport_unavailable'::text,NULL::uuid,NULL::text,NULL::text,
            NULL::bigint,NULL::bigint,0::bigint,t.token_limit,t.rate_micros_per_million,NULL::text;
        RETURN;
    END IF;
    SELECT max_voyage_run_cost_micros INTO STRICT v_budget
        FROM pipeline.site_architect_execution_policies_v1
        WHERE start_role=b.issued_by AND context_key=b.context_key AND tenant_id=v_tenant
          AND revision=b.policy_revision AND enabled FOR SHARE;
    v_reserved:=ceil(t.token_limit::numeric*t.rate_micros_per_million/1000000)::bigint;
    SELECT coalesce(sum(coalesce(actual_cost,reserved_cost)),0) INTO v_total
        FROM pipeline.knowledge_vector_paid_dispatches_v2 WHERE run_id=p_run;
    IF v_reserved<=0 OR v_total+v_reserved>v_budget
    THEN RAISE EXCEPTION 'Embedding run monetary budget exceeded' USING ERRCODE='AV001'; END IF;
    INSERT INTO pipeline.knowledge_vector_paid_dispatches_v2(
        run_id,instance,tenant_id,context_key,parent_run,child_run,dispatch_key,parent_sha,
        input_sha,operation_id,source_prepared,model,token_limit,rate_micros_per_million,reserved_cost)
    VALUES(p_run,p_instance,v_tenant,b.context_key,p_parent_run,p_child_run,p_dispatch,v_sha,
        v_input_sha,'knowledge.embeddings.compute',v_source_prepared,p_model,t.token_limit,t.rate_micros_per_million,v_reserved)
    RETURNING nonce INTO v_nonce;
    RETURN QUERY SELECT 'started'::text,v_nonce,NULL::text,NULL::text,
        NULL::bigint,NULL::bigint,v_reserved,t.token_limit,t.rate_micros_per_million,NULL::text;
END;
$$;

CREATE FUNCTION pipeline.confirm_knowledge_embedding_v2(
    p_run UUID,p_instance TEXT,p_nonce UUID,p_dispatch TEXT,p_result_sha TEXT,
    p_tokens BIGINT,p_cost BIGINT)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE a pipeline.knowledge_vector_paid_dispatches_v2%ROWTYPE;
    v_sha TEXT;
BEGIN
    IF NOT pipeline.knowledge_vector_worker_identity_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_nonce IS NULL OR p_dispatch IS NULL OR p_tokens IS NULL OR p_cost IS NULL
       OR coalesce(p_result_sha,'') !~ '^[0-9a-f]{64}$'
       OR has_any_column_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','UPDATE')
       OR has_table_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','DELETE')
       OR has_table_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','TRUNCATE')
    THEN RAISE EXCEPTION 'Embedding receipt identity denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    SELECT * INTO STRICT a FROM pipeline.knowledge_vector_paid_dispatches_v2
        WHERE run_id=p_run AND instance=p_instance;
    IF a.reused_from_dispatch_key IS NOT NULL OR a.started_by<>session_user
       OR a.tenant_id IS DISTINCT FROM pipeline.current_session_tenant_v1()
       OR a.nonce<>p_nonce OR a.dispatch_key<>p_dispatch OR p_tokens NOT BETWEEN 1 AND a.token_limit
       OR p_cost<>ceil(p_tokens::numeric*a.rate_micros_per_million/1000000)
       OR p_cost NOT BETWEEN 1 AND a.reserved_cost
    THEN RAISE EXCEPTION 'Embedding send permit or usage denied' USING ERRCODE='AV001'; END IF;
    IF a.result_sha IS NOT NULL THEN
        IF a.result_sha<>p_result_sha OR a.used_tokens<>p_tokens OR a.actual_cost<>p_cost
        THEN RAISE EXCEPTION 'Embedding immutable receipt conflict' USING ERRCODE='AV001'; END IF;
        RETURN a.result_sha;
    END IF;
    UPDATE pipeline.knowledge_vector_paid_dispatches_v2
        SET result_sha=p_result_sha,used_tokens=p_tokens,actual_cost=p_cost,
            confirmed_at=clock_timestamp()
        WHERE run_id=p_run AND instance=p_instance RETURNING result_sha INTO v_sha;
    RETURN v_sha;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.begin_knowledge_embedding_v2(
    UUID,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA,TEXT,BOOLEAN) FROM PUBLIC;
REVOKE ALL ON FUNCTION pipeline.confirm_knowledge_embedding_v2(
    UUID,TEXT,UUID,TEXT,TEXT,BIGINT,BIGINT) FROM PUBLIC;

-- Private verification of the business receipt, never vector storage.
-- The native vector owner separately verifies Qdrant coordinates and digest.
CREATE FUNCTION pipeline.require_knowledge_embedding_reference_v1(
    p_reference BYTEA,p_context TEXT,p_require_prepared BOOLEAN)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_ref JSONB;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.knowledge_vector_worker_identity_v1()
       OR p_require_prepared IS NULL
       OR coalesce(octet_length(p_reference),0) NOT BETWEEN 1 AND 524288
       OR p_context IS NULL
    THEN RAISE EXCEPTION 'Embedding reference identity denied' USING ERRCODE='AV001'; END IF;
    v_ref:=convert_from(p_reference,'UTF8')::jsonb;
    IF v_ref#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR ('topic|'||(v_ref#>>'{scope,site_key}')||'|'||(v_ref#>>'{scope,topic_key}'))
           IS DISTINCT FROM p_context
       OR coalesce(v_ref->>'origin','') !~ '^[0-9a-f]{64}$'
       OR coalesce(v_ref->>'request_sha256','') !~ '^[0-9a-f]{64}$'
       OR coalesce(v_ref->>'result_sha256','') !~ '^[0-9a-f]{64}$'
       OR NOT EXISTS(
           SELECT 1 FROM pipeline.knowledge_vector_paid_dispatches_v2 a
           WHERE a.tenant_id=v_tenant AND a.context_key=p_context
             AND a.model=v_ref#>>'{profile,model}'
             AND coalesce(a.reused_from_dispatch_key,a.dispatch_key)=v_ref->>'origin'
             AND a.input_sha=v_ref->>'request_sha256'
             AND a.result_sha=v_ref->>'result_sha256'
             AND a.confirmed_at IS NOT NULL
             AND (NOT p_require_prepared OR a.source_prepared))
    THEN RAISE EXCEPTION 'Embedding reference confirmed receipt missing' USING ERRCODE='AV001'; END IF;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_knowledge_embedding_reference_v1(BYTEA,TEXT,BOOLEAN) FROM PUBLIC;

COMMIT;
