-- An installed workspace authorizes the Start and its entire cost budget.
-- Every paid provider receipt, cache/reuse lookup and unit lock stays scoped
-- to the concrete topic in the exact admitted input. Preserve the original
-- Start context for History attestation and budget selection. Confirmation
-- already checks the exact stored target, provider permit and immutable result.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE OR REPLACE FUNCTION pipeline.find_knowledge_embedding_reuse_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,
    p_input BYTEA,p_identities JSONB)
RETURNS SETOF JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE b pipeline.operation_dag_business_runs_v1%ROWTYPE;
    v_input JSONB;v_unit TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_context TEXT;
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.knowledge_vector_worker_identity_v1()
       OR p_run IS NULL OR coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 524288
       OR jsonb_typeof(p_identities) IS DISTINCT FROM 'array'
       OR coalesce(octet_length(p_identities::text),0) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Embedding reuse lookup identity denied' USING ERRCODE='AV001'; END IF;
    IF jsonb_array_length(p_identities) NOT BETWEEN 1 AND 16
    THEN RAISE EXCEPTION 'Embedding reuse lookup bound exceeded' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    SELECT * INTO STRICT b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_input#>>'{scope,site_key}')||'|'||(v_input#>>'{scope,topic_key}');
    IF b.tenant_id IS DISTINCT FROM v_tenant
    THEN RAISE EXCEPTION 'Embedding reuse scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'knowledge.embeddings.compute','knowledge_vector','knowledge.embeddings.compute',
        'knowledge.embedding_request');

    IF v_input#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR NOT pipeline.site_architect_policy_context_matches_v1(b.context_key,v_context,v_tenant)
    THEN RAISE EXCEPTION 'Embedding reuse input scope denied' USING ERRCODE='AV001'; END IF;
    -- Discovery and begin must share one transaction to freeze candidates.
    FOREACH v_unit IN ARRAY pipeline.knowledge_embedding_input_units_v1(v_input) LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended(
            'voyage-embedding-unit|'||jsonb_build_array(v_tenant,v_context,v_unit)::text,0));
    END LOOP;
    -- The trusted owner derives identities from admitted request bytes.
    -- Context matching uses document hash and ordinal, not business labels.
    RETURN QUERY
        SELECT DISTINCT picked.reference_manifest
        FROM jsonb_array_elements(p_identities) want
        CROSS JOIN LATERAL (
            SELECT a.reference_manifest
            FROM pipeline.knowledge_vector_paid_dispatches_v2 a
            WHERE a.tenant_id=v_tenant AND a.context_key=v_context
              AND a.model=v_input#>>'{profile,model}'
              AND a.reference_manifest IS NOT NULL
              AND a.reference_manifest->'profile'=v_input->'profile'
              AND a.reference_manifest->'scope'=v_input->'scope'
              AND a.reference_manifest->'items' @> jsonb_build_array(
                  jsonb_build_object('text_hash',want->'text_hash',
                      'context',CASE WHEN want->'context'='null'::jsonb
                          THEN 'null'::jsonb ELSE jsonb_build_object(
                              'document_hash',want#>'{context,document_hash}',
                              'chunk_order',want#>'{context,chunk_order}') END))
            ORDER BY a.confirmed_at,a.dispatch_key LIMIT 1
        ) picked;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.begin_knowledge_embedding_v2(
    p_run UUID,p_instance TEXT,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT,
    p_parent BYTEA,p_input BYTEA,p_model TEXT,p_can_send BOOLEAN,p_missing JSONB)
RETURNS TABLE(state TEXT,send_permit UUID,result_origin TEXT,result_hash TEXT,
    tokens BIGINT,cost BIGINT,reservation BIGINT,token_ceiling BIGINT,token_rate BIGINT,
    reused_from TEXT,result_manifest JSONB)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE b pipeline.operation_dag_business_runs_v1%ROWTYPE;
    a pipeline.knowledge_vector_paid_dispatches_v2%ROWTYPE;
    t pipeline.site_architect_voyage_tariffs_v1%ROWTYPE;
    v_scope JSONB;v_sha TEXT;v_input_sha TEXT;v_budget BIGINT;v_reserved BIGINT;v_total NUMERIC;
    v_nonce UUID;v_source_prepared BOOLEAN;v_parent JSONB;
    v_units TEXT[];v_paid_units TEXT[];v_unit TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_context TEXT;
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
    v_scope:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_scope#>>'{scope,site_key}')||'|'||(v_scope#>>'{scope,topic_key}');
    v_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    v_input_sha:=encode(public.digest(p_input,'sha256'),'hex');
    IF b.tenant_id IS DISTINCT FROM v_tenant OR b.policy_start_sha256 IS DISTINCT FROM v_sha
       OR b.issued_by=session_user
       OR v_scope#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR NOT pipeline.site_architect_policy_context_matches_v1(b.context_key,v_context,v_tenant)
    THEN RAISE EXCEPTION 'Embedding authorized parent denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO a FROM pipeline.knowledge_vector_paid_dispatches_v2
        WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF a.started_by<>session_user OR a.parent_run<>p_parent_run OR a.child_run<>p_child_run
           OR a.tenant_id IS DISTINCT FROM v_tenant OR a.context_key IS DISTINCT FROM v_context
           OR a.dispatch_key<>p_dispatch OR a.parent_sha<>v_sha OR a.input_sha<>v_input_sha
           OR a.model IS DISTINCT FROM p_model
        THEN RAISE EXCEPTION 'Embedding attempt identity conflict' USING ERRCODE='AV001'; END IF;
        IF a.result_sha IS NULL THEN
            RETURN QUERY SELECT 'uncertain'::text,NULL::uuid,NULL::text,NULL::text,
                NULL::bigint,NULL::bigint,a.reserved_cost,a.token_limit,a.rate_micros_per_million,NULL::text,NULL::jsonb;
        ELSE
            RETURN QUERY SELECT CASE WHEN a.reused_from_dispatch_key IS NULL
                    THEN 'confirmed'::text ELSE 'reused'::text END,
                NULL::uuid,coalesce(a.reused_from_dispatch_key,a.dispatch_key),a.result_sha,a.used_tokens,a.actual_cost,
                a.reserved_cost,a.token_limit,a.rate_micros_per_million,a.reused_from_dispatch_key,
                (SELECT x.reference_manifest FROM pipeline.knowledge_vector_paid_dispatches_v2 x
                    WHERE x.dispatch_key=coalesce(a.reused_from_dispatch_key,a.dispatch_key));
        END IF;
        RETURN;
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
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

    IF p_model IN ('rerank-3','rerank-3-lite')
       OR v_scope#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_scope#>>'{profile,model}' IS DISTINCT FROM p_model
       OR NOT pipeline.site_architect_policy_context_matches_v1(b.context_key,v_context,v_tenant)
    THEN RAISE EXCEPTION 'Embedding scope or model denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO t FROM pipeline.site_architect_voyage_tariffs_v1
        WHERE model=p_model AND enabled FOR SHARE;
    IF NOT FOUND
    THEN RAISE EXCEPTION 'Embedding installed tariff mismatch' USING ERRCODE='AV001'; END IF;
    v_units:=pipeline.knowledge_embedding_input_units_v1(v_scope);
    -- All overlapping requests take the same unit locks in the same order.
    -- Independent inputs do not share a global model/tenant lock.
    FOREACH v_unit IN ARRAY v_units LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended(
            'voyage-embedding-unit|'||jsonb_build_array(v_tenant,v_context,v_unit)::text,0));
    END LOOP;
    SELECT * INTO a FROM pipeline.knowledge_vector_paid_dispatches_v2 x
        WHERE x.tenant_id=v_tenant AND x.context_key=v_context AND x.model=p_model
          AND x.reused_from_dispatch_key IS NULL
          AND x.input_sha=v_input_sha AND x.confirmed_at IS NOT NULL
        ORDER BY x.confirmed_at,x.dispatch_key LIMIT 1;
    IF FOUND THEN
        INSERT INTO pipeline.knowledge_vector_paid_dispatches_v2(
            run_id,instance,tenant_id,context_key,parent_run,child_run,dispatch_key,parent_sha,
            input_sha,input_units,paid_units,operation_id,source_prepared,model,token_limit,rate_micros_per_million,reserved_cost,
            reused_from_dispatch_key,result_sha,used_tokens,actual_cost,confirmed_at)
        VALUES(p_run,p_instance,v_tenant,v_context,p_parent_run,p_child_run,p_dispatch,v_sha,
            v_input_sha,v_units,ARRAY[]::text[],'knowledge.embeddings.compute',v_source_prepared,p_model,a.token_limit,a.rate_micros_per_million,0,
            a.dispatch_key,a.result_sha,0,0,clock_timestamp());
        RETURN QUERY SELECT 'reused'::text,NULL::uuid,coalesce(a.reused_from_dispatch_key,a.dispatch_key),a.result_sha,
            0::bigint,0::bigint,0::bigint,a.token_limit,a.rate_micros_per_million,a.dispatch_key,a.reference_manifest;
        RETURN;
    END IF;
    IF EXISTS(SELECT 1 FROM pipeline.knowledge_vector_paid_dispatches_v2 x
        WHERE x.tenant_id=v_tenant AND x.context_key=v_context AND x.model=p_model
          AND x.reused_from_dispatch_key IS NULL
          AND x.paid_units && v_units AND x.confirmed_at IS NULL)
    THEN
        RETURN QUERY SELECT 'prior_unconfirmed'::text,NULL::uuid,NULL::text,NULL::text,
            NULL::bigint,NULL::bigint,0::bigint,t.token_limit,t.rate_micros_per_million,NULL::text,NULL::jsonb;
        RETURN;
    END IF;
    IF p_missing IS NOT NULL AND NOT p_can_send THEN
        RETURN QUERY SELECT 'transport_unavailable'::text,NULL::uuid,NULL::text,NULL::text,
            NULL::bigint,NULL::bigint,0::bigint,t.token_limit,t.rate_micros_per_million,NULL::text,NULL::jsonb;
        RETURN;
    END IF;
    -- Only unknown units can be charged, and all omitted units must be
    -- independently confirmed in the same scope and profile.
    v_paid_units:=ARRAY[]::text[];
    IF p_missing IS NOT NULL THEN
        IF p_missing->'scope' IS DISTINCT FROM v_scope->'scope'
           OR p_missing->'profile' IS DISTINCT FROM v_scope->'profile'
           OR p_missing#>>'{corpus,kind}' IS DISTINCT FROM v_scope#>>'{corpus,kind}'
        THEN RAISE EXCEPTION 'Embedding paid subset scope denied' USING ERRCODE='AV001'; END IF;
        v_paid_units:=pipeline.knowledge_embedding_input_units_v1(p_missing);
        IF NOT (v_paid_units <@ v_units)
        THEN RAISE EXCEPTION 'Embedding paid subset not admitted' USING ERRCODE='AV001'; END IF;
    END IF;
    IF EXISTS(
        SELECT 1 FROM unnest(v_units) unit_hash
        WHERE (unit_hash=ANY(v_paid_units)) = (EXISTS(
            SELECT 1 FROM pipeline.knowledge_vector_paid_dispatches_v2 x
            WHERE x.tenant_id=v_tenant AND x.context_key=v_context AND x.model=p_model
              AND x.reference_manifest IS NOT NULL AND x.input_units @> ARRAY[unit_hash]::text[])))
    THEN RAISE EXCEPTION 'Embedding paid subset differs from confirmed units' USING ERRCODE='AV001'; END IF;
    SELECT max_voyage_run_cost_micros INTO STRICT v_budget
        FROM pipeline.site_architect_execution_policies_v1
        WHERE start_role=b.issued_by AND context_key=b.context_key AND tenant_id=v_tenant
          AND revision=b.policy_revision AND enabled FOR SHARE;
    v_reserved:=CASE WHEN cardinality(v_paid_units)=0 THEN 0 ELSE
        ceil(t.token_limit::numeric*t.rate_micros_per_million/1000000)::bigint END;
    SELECT coalesce(sum(coalesce(actual_cost,reserved_cost)),0) INTO v_total
        FROM pipeline.knowledge_vector_paid_dispatches_v2 WHERE run_id=p_run;
    IF v_reserved<0 OR v_total+v_reserved>v_budget
    THEN RAISE EXCEPTION 'Embedding run monetary budget exceeded' USING ERRCODE='AV001'; END IF;
    INSERT INTO pipeline.knowledge_vector_paid_dispatches_v2(
        run_id,instance,tenant_id,context_key,parent_run,child_run,dispatch_key,parent_sha,
        input_sha,input_units,paid_units,operation_id,source_prepared,model,token_limit,rate_micros_per_million,reserved_cost)
    VALUES(p_run,p_instance,v_tenant,v_context,p_parent_run,p_child_run,p_dispatch,v_sha,
        v_input_sha,v_units,v_paid_units,'knowledge.embeddings.compute',v_source_prepared,p_model,t.token_limit,t.rate_micros_per_million,v_reserved)
    RETURNING nonce INTO v_nonce;
    RETURN QUERY SELECT 'started'::text,v_nonce,NULL::text,NULL::text,
        NULL::bigint,NULL::bigint,v_reserved,t.token_limit,t.rate_micros_per_million,NULL::text,NULL::jsonb;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.begin_knowledge_rerank_v1(
    p_run UUID,p_instance TEXT,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT,
    p_parent BYTEA,p_input BYTEA,p_can_send BOOLEAN)
RETURNS TABLE(state TEXT,send_permit UUID,result_bytes BYTEA,result_hash TEXT,
    tokens BIGINT,cost BIGINT,reservation BIGINT,token_ceiling BIGINT,token_rate BIGINT,
    reused_from TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE b pipeline.operation_dag_business_runs_v1%ROWTYPE;
    a pipeline.knowledge_vector_paid_dispatches_v2%ROWTYPE;
    t pipeline.site_architect_voyage_tariffs_v1%ROWTYPE;
    v_input JSONB;v_model TEXT;v_sha TEXT;v_input_sha TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_budget BIGINT;v_reserved BIGINT;v_total NUMERIC;v_nonce UUID;
    v_parent JSONB;v_source_prepared BOOLEAN;
    v_context TEXT;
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
    THEN RAISE EXCEPTION 'Rerank owner identity denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    SELECT * INTO STRICT b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run;
    v_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    v_input_sha:=encode(public.digest(p_input,'sha256'),'hex');
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_input#>>'{scope,site_key}')||'|'||(v_input#>>'{scope,topic_key}');
    v_model:=v_input->>'model';
    IF b.tenant_id IS DISTINCT FROM v_tenant OR b.policy_start_sha256 IS DISTINCT FROM v_sha
       OR b.issued_by=session_user OR coalesce(v_model,'') NOT IN ('rerank-3','rerank-3-lite')
       OR v_input#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR NOT pipeline.site_architect_policy_context_matches_v1(b.context_key,v_context,v_tenant)
    THEN RAISE EXCEPTION 'Rerank authorized scope denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO a FROM pipeline.knowledge_vector_paid_dispatches_v2
        WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF a.operation_id<>'knowledge.rerank' OR a.started_by<>session_user
           OR a.tenant_id IS DISTINCT FROM v_tenant OR a.context_key IS DISTINCT FROM v_context
           OR a.parent_run<>p_parent_run OR a.child_run<>p_child_run
           OR a.dispatch_key<>p_dispatch OR a.parent_sha<>v_sha OR a.input_sha<>v_input_sha
           OR a.model IS DISTINCT FROM v_model
        THEN RAISE EXCEPTION 'Rerank attempt identity conflict' USING ERRCODE='AV001'; END IF;
        IF a.result_sha IS NULL THEN
            RETURN QUERY SELECT 'uncertain'::text,NULL::uuid,NULL::bytea,NULL::text,
                NULL::bigint,NULL::bigint,a.reserved_cost,a.token_limit,a.rate_micros_per_million,NULL::text;
        ELSE
            RETURN QUERY SELECT CASE WHEN a.reused_from_dispatch_key IS NULL
                    THEN 'confirmed'::text ELSE 'reused'::text END,
                NULL::uuid,(SELECT x.ranking_bytes FROM pipeline.knowledge_vector_paid_dispatches_v2 x
                    WHERE x.dispatch_key=coalesce(a.reused_from_dispatch_key,a.dispatch_key)),
                a.result_sha,a.used_tokens,a.actual_cost,a.reserved_cost,
                a.token_limit,a.rate_micros_per_million,a.reused_from_dispatch_key;
        END IF;
        RETURN;
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'knowledge.rerank','knowledge_vector','knowledge.rerank','knowledge.rerank_request');
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    SELECT EXISTS(
        SELECT 1 FROM pipeline.site_architect_produced_inputs_v1 h
        JOIN LATERAL jsonb_array_elements(v_parent#>'{plan,nodes}') producer ON
            producer->>'instance'=h.producer_evidence->>'producer'
        WHERE h.run_id=p_run AND h.instance=p_instance AND h.port='input'
          AND h.tenant_id=v_tenant AND h.context_key=b.context_key
          AND h.parent_run=p_parent_run AND h.parent_sha256=v_sha
          AND h.schema_id='knowledge.rerank_request' AND h.schema_revision=1
          AND h.input_sha256=v_input_sha AND h.recorded_by<>session_user
          AND producer->'operation'='{"id":"evidence.sources.prepare_rerank","revision":1}'::jsonb
          AND v_parent->'owner_commands'->(producer->>'instance')->>'owner'='postgres_store'
    ) INTO v_source_prepared;
    SELECT * INTO t FROM pipeline.site_architect_voyage_tariffs_v1
        WHERE model=v_model AND enabled FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Rerank installed tariff missing' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(
        'voyage-rerank|'||jsonb_build_array(v_tenant,v_context,v_model,v_input_sha)::text,0));
    SELECT * INTO a FROM pipeline.knowledge_vector_paid_dispatches_v2 x
        WHERE x.tenant_id=v_tenant AND x.context_key=v_context AND x.model=v_model
          AND x.operation_id='knowledge.rerank' AND x.reused_from_dispatch_key IS NULL
          AND x.input_sha=v_input_sha AND x.confirmed_at IS NOT NULL
        ORDER BY x.confirmed_at,x.dispatch_key LIMIT 1;
    IF FOUND THEN
        INSERT INTO pipeline.knowledge_vector_paid_dispatches_v2(
            run_id,instance,tenant_id,context_key,parent_run,child_run,dispatch_key,parent_sha,
            input_sha,input_units,paid_units,operation_id,source_prepared,model,
            token_limit,rate_micros_per_million,reserved_cost,reused_from_dispatch_key,
            result_sha,used_tokens,actual_cost,confirmed_at)
        VALUES(p_run,p_instance,v_tenant,v_context,p_parent_run,p_child_run,p_dispatch,v_sha,
            v_input_sha,ARRAY[v_input_sha],ARRAY[]::text[],'knowledge.rerank',v_source_prepared,v_model,
            a.token_limit,a.rate_micros_per_million,0,a.dispatch_key,a.result_sha,0,0,clock_timestamp());
        RETURN QUERY SELECT 'reused'::text,NULL::uuid,a.ranking_bytes,a.result_sha,
            0::bigint,0::bigint,0::bigint,a.token_limit,a.rate_micros_per_million,a.dispatch_key;
        RETURN;
    END IF;
    IF EXISTS(SELECT 1 FROM pipeline.knowledge_vector_paid_dispatches_v2 x
        WHERE x.tenant_id=v_tenant AND x.context_key=v_context AND x.model=v_model
          AND x.operation_id='knowledge.rerank' AND x.input_sha=v_input_sha
          AND x.confirmed_at IS NULL)
    THEN RETURN QUERY SELECT 'prior_unconfirmed'::text,NULL::uuid,NULL::bytea,NULL::text,
        NULL::bigint,NULL::bigint,0::bigint,t.token_limit,t.rate_micros_per_million,NULL::text; RETURN; END IF;
    IF NOT p_can_send THEN
        RETURN QUERY SELECT 'transport_unavailable'::text,NULL::uuid,NULL::bytea,NULL::text,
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
    THEN RAISE EXCEPTION 'Voyage run monetary budget exceeded' USING ERRCODE='AV001'; END IF;
    INSERT INTO pipeline.knowledge_vector_paid_dispatches_v2(
        run_id,instance,tenant_id,context_key,parent_run,child_run,dispatch_key,parent_sha,
        input_sha,input_units,paid_units,operation_id,source_prepared,model,
        token_limit,rate_micros_per_million,reserved_cost)
    VALUES(p_run,p_instance,v_tenant,v_context,p_parent_run,p_child_run,p_dispatch,v_sha,
        v_input_sha,ARRAY[v_input_sha],ARRAY[v_input_sha],'knowledge.rerank',v_source_prepared,v_model,
        t.token_limit,t.rate_micros_per_million,v_reserved)
    RETURNING nonce INTO v_nonce;
    RETURN QUERY SELECT 'started'::text,v_nonce,NULL::bytea,NULL::text,
        NULL::bigint,NULL::bigint,v_reserved,t.token_limit,t.rate_micros_per_million,NULL::text;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.begin_knowledge_multimodal_v1(
    p_run UUID,p_instance TEXT,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT,
    p_parent BYTEA,p_input BYTEA,p_canonical BYTEA,p_identities JSONB,p_can_send BOOLEAN)
RETURNS TABLE(state TEXT,send_permit UUID,result_manifest JSONB,result_hash TEXT,
    tokens BIGINT,cost BIGINT,reservation BIGINT,token_ceiling BIGINT,token_rate BIGINT,
    text_ceiling BIGINT,image_ceiling BIGINT,video_ceiling BIGINT,pixel_rate BIGINT,
    reused_from TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE b pipeline.operation_dag_business_runs_v1%ROWTYPE;
    a pipeline.knowledge_vector_paid_dispatches_v2%ROWTYPE;
    t pipeline.site_architect_voyage_tariffs_v1%ROWTYPE;
    v_input JSONB;v_sha TEXT;v_input_sha TEXT;v_identity_sha TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_budget BIGINT;v_reserved BIGINT;v_total NUMERIC;v_nonce UUID;
    v_units TEXT[];v_unit TEXT;v_context TEXT;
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
       OR coalesce(octet_length(p_canonical),0) NOT BETWEEN 1 AND 524288
       OR coalesce(octet_length(p_identities::text),0) NOT BETWEEN 1 AND 524288
       OR has_any_column_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','SELECT,INSERT,UPDATE')
       OR has_table_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','DELETE,TRUNCATE')
    THEN RAISE EXCEPTION 'Multimodal owner identity denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    SELECT * INTO STRICT b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run;
    v_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_input_sha:=encode(public.digest(p_canonical,'sha256'),'hex');
    v_identity_sha:=encode(public.digest(convert_to(jsonb_build_array(
        v_input->'scope',v_input->'profile',p_identities)::text,'UTF8'),'sha256'),'hex');
    v_context:='topic|'||(v_input#>>'{scope,site_key}')||'|'||(v_input#>>'{scope,topic_key}');
    IF b.tenant_id IS DISTINCT FROM v_tenant OR b.policy_start_sha256 IS DISTINCT FROM v_sha
       OR b.issued_by=session_user OR NOT pipeline.site_architect_policy_context_matches_v1(b.context_key,v_context,v_tenant)
       OR v_input#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_input IS DISTINCT FROM convert_from(p_canonical,'UTF8')::jsonb
       OR v_input#>>'{profile,model}' IS DISTINCT FROM 'voyage-multimodal-3.5'
       OR v_input#>>'{profile,dimension}' IS DISTINCT FROM '1024'
       OR coalesce(v_input#>>'{profile,mode}','') NOT IN ('query','document','peer')
       OR jsonb_typeof(v_input->'items') IS DISTINCT FROM 'array'
       OR jsonb_typeof(p_identities) IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'Multimodal authorized scope denied' USING ERRCODE='AV001'; END IF;
    IF jsonb_array_length(v_input->'items') NOT BETWEEN 1 AND 16
       OR jsonb_array_length(p_identities)<>jsonb_array_length(v_input->'items')
       OR EXISTS (
           SELECT 1 FROM jsonb_array_elements(v_input->'items') WITH ORDINALITY AS i(value,n)
           JOIN jsonb_array_elements(p_identities) WITH ORDINALITY AS j(value,n) USING(n)
           WHERE j.value->>'key' IS DISTINCT FROM i.value->>'key'
              OR coalesce(octet_length(i.value->>'key'),0) NOT BETWEEN 1 AND 128
              OR (j.value-ARRAY['key','parts']::text[])<>'{}'::jsonb
              OR jsonb_typeof(i.value->'content') IS DISTINCT FROM 'array'
              OR jsonb_typeof(j.value->'parts') IS DISTINCT FROM 'array'
              OR jsonb_array_length(i.value->'content') NOT BETWEEN 1 AND 128
              OR jsonb_array_length(i.value->'content')<>jsonb_array_length(j.value->'parts')
              OR EXISTS (
                  SELECT 1 FROM jsonb_array_elements(i.value->'content') WITH ORDINALITY AS p(value,n)
                  JOIN jsonb_array_elements(j.value->'parts') WITH ORDINALITY AS q(value,n) USING(n)
                  WHERE NOT coalesce(CASE p.value->>'kind'
                      WHEN 'media' THEN q.value=p.value
                      WHEN 'text' THEN q.value->>'kind'='text'
                          AND (q.value-ARRAY['kind','text_hash']::text[])='{}'::jsonb
                          AND coalesce(q.value->>'text_hash','') ~ '^[0-9a-f]{64}$'
                      ELSE FALSE END,FALSE)))
    THEN RAISE EXCEPTION 'Multimodal content identities denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'knowledge.multimodal.compute','knowledge_vector','knowledge.multimodal.compute',
        'knowledge.multimodal_request');
    -- Lock actual ordered provider content, not labels or batch composition.
    SELECT array_agg(DISTINCT h ORDER BY h) INTO v_units FROM (
        SELECT encode(public.digest(convert_to(jsonb_build_array(
            'knowledge.multimodal.unit.v1',v_input->'profile',i->'content')::text,'UTF8'),'sha256'),'hex') h
        FROM jsonb_array_elements(v_input->'items') i) units;
    FOREACH v_unit IN ARRAY v_units LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended(
            'voyage-multimodal-unit|'||jsonb_build_array(v_tenant,v_context,v_unit)::text,0));
    END LOOP;
    SELECT * INTO a FROM pipeline.knowledge_vector_paid_dispatches_v2
        WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF a.operation_id<>'knowledge.multimodal.compute' OR a.started_by<>session_user
           OR a.tenant_id IS DISTINCT FROM v_tenant OR a.context_key IS DISTINCT FROM v_context
           OR a.parent_run<>p_parent_run OR a.child_run<>p_child_run
           OR a.dispatch_key<>p_dispatch OR a.parent_sha<>v_sha OR a.input_sha<>v_input_sha
           OR a.multimodal_identity_sha IS DISTINCT FROM v_identity_sha
        THEN RAISE EXCEPTION 'Multimodal attempt identity conflict' USING ERRCODE='AV001'; END IF;
        RETURN QUERY SELECT CASE WHEN a.result_sha IS NULL THEN 'uncertain'::text
                WHEN a.reused_from_dispatch_key IS NOT NULL THEN 'reused'::text ELSE 'confirmed'::text END,
            NULL::uuid,(SELECT x.reference_manifest FROM pipeline.knowledge_vector_paid_dispatches_v2 x
                WHERE x.dispatch_key=coalesce(a.reused_from_dispatch_key,a.dispatch_key)),
            a.result_sha,a.used_tokens,a.actual_cost,a.reserved_cost,a.token_limit,
            a.rate_micros_per_million,a.max_text_tokens,a.max_image_pixels,a.max_video_pixels,
            a.pixel_rate,a.reused_from_dispatch_key;
        RETURN;
    END IF;
    SELECT * INTO t FROM pipeline.site_architect_voyage_tariffs_v1
        WHERE model='voyage-multimodal-3.5' AND enabled FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Multimodal installed tariff missing' USING ERRCODE='AV001'; END IF;
    SELECT * INTO a FROM pipeline.knowledge_vector_paid_dispatches_v2 x
        WHERE x.tenant_id=v_tenant AND x.context_key=v_context
          AND x.operation_id='knowledge.multimodal.compute' AND x.reused_from_dispatch_key IS NULL
          AND x.input_sha=v_input_sha AND x.multimodal_identity_sha=v_identity_sha
          AND x.confirmed_at IS NOT NULL
        ORDER BY x.confirmed_at,x.dispatch_key LIMIT 1;
    IF FOUND THEN
        INSERT INTO pipeline.knowledge_vector_paid_dispatches_v2(
            run_id,instance,tenant_id,context_key,parent_run,child_run,dispatch_key,parent_sha,
            input_sha,input_units,paid_units,operation_id,source_prepared,model,
            token_limit,rate_micros_per_million,reserved_cost,max_text_tokens,max_image_pixels,
            max_video_pixels,pixel_rate,multimodal_identity_sha,reused_from_dispatch_key,
            result_sha,used_tokens,actual_cost,confirmed_at)
        VALUES(p_run,p_instance,v_tenant,v_context,p_parent_run,p_child_run,p_dispatch,v_sha,
            v_input_sha,v_units,ARRAY[]::text[],'knowledge.multimodal.compute',FALSE,a.model,
            a.token_limit,a.rate_micros_per_million,0,a.max_text_tokens,a.max_image_pixels,
            a.max_video_pixels,a.pixel_rate,v_identity_sha,a.dispatch_key,
            a.result_sha,0,0,clock_timestamp());
        RETURN QUERY SELECT 'reused'::text,NULL::uuid,a.reference_manifest,a.result_sha,
            0::bigint,0::bigint,0::bigint,a.token_limit,a.rate_micros_per_million,
            a.max_text_tokens,a.max_image_pixels,a.max_video_pixels,a.pixel_rate,a.dispatch_key;
        RETURN;
    END IF;
    IF EXISTS(SELECT 1 FROM pipeline.knowledge_vector_paid_dispatches_v2 x
        WHERE x.tenant_id=v_tenant AND x.context_key=v_context
          AND x.operation_id='knowledge.multimodal.compute'
          AND x.paid_units && v_units AND x.confirmed_at IS NULL)
    THEN RETURN QUERY SELECT 'prior_unconfirmed'::text,NULL::uuid,NULL::jsonb,NULL::text,
        NULL::bigint,NULL::bigint,0::bigint,t.token_limit,t.rate_micros_per_million,
        t.max_text_tokens,t.max_image_pixels,t.max_video_pixels,t.pixel_rate,NULL::text;
        RETURN; END IF;
    IF NOT p_can_send THEN
        RETURN QUERY SELECT 'transport_unavailable'::text,NULL::uuid,NULL::jsonb,NULL::text,
            NULL::bigint,NULL::bigint,0::bigint,t.token_limit,t.rate_micros_per_million,
            t.max_text_tokens,t.max_image_pixels,t.max_video_pixels,t.pixel_rate,NULL::text;
        RETURN;
    END IF;
    SELECT max_voyage_run_cost_micros INTO STRICT v_budget
        FROM pipeline.site_architect_execution_policies_v1
        WHERE start_role=b.issued_by AND context_key=b.context_key AND tenant_id=v_tenant
          AND revision=b.policy_revision AND enabled FOR SHARE;
    v_reserved:=ceil((t.max_text_tokens::numeric*t.rate_micros_per_million*1000
        +(t.max_image_pixels::numeric+t.max_video_pixels)*t.pixel_rate)/1000000000)::bigint;
    SELECT coalesce(sum(coalesce(actual_cost,reserved_cost)),0) INTO v_total
        FROM pipeline.knowledge_vector_paid_dispatches_v2 WHERE run_id=p_run;
    IF v_reserved<=0 OR v_total+v_reserved>v_budget
    THEN RAISE EXCEPTION 'Voyage run monetary budget exceeded' USING ERRCODE='AV001'; END IF;
    INSERT INTO pipeline.knowledge_vector_paid_dispatches_v2(
        run_id,instance,tenant_id,context_key,parent_run,child_run,dispatch_key,parent_sha,
        input_sha,input_units,paid_units,operation_id,source_prepared,model,
        token_limit,rate_micros_per_million,reserved_cost,max_text_tokens,max_image_pixels,
        max_video_pixels,pixel_rate,multimodal_identity_sha)
    VALUES(p_run,p_instance,v_tenant,v_context,p_parent_run,p_child_run,p_dispatch,v_sha,
        v_input_sha,v_units,v_units,'knowledge.multimodal.compute',FALSE,t.model,
        t.token_limit,t.rate_micros_per_million,v_reserved,t.max_text_tokens,t.max_image_pixels,
        t.max_video_pixels,t.pixel_rate,v_identity_sha)
    RETURNING nonce INTO v_nonce;
    RETURN QUERY SELECT 'started'::text,v_nonce,NULL::jsonb,NULL::text,
        NULL::bigint,NULL::bigint,v_reserved,t.token_limit,t.rate_micros_per_million,
        t.max_text_tokens,t.max_image_pixels,t.max_video_pixels,t.pixel_rate,NULL::text;
END;
$$;

COMMIT;
