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
        ('voyage-4-large','voyage-4','voyage-4-lite','voyage-context-4','voyage-code-4','rerank-3','rerank-3-lite','voyage-multimodal-3.5')),
    token_limit BIGINT NOT NULL CHECK(token_limit BETWEEN 1 AND 10000000),
    rate_micros_per_million BIGINT NOT NULL
        CHECK(rate_micros_per_million BETWEEN 1 AND 1000000000),
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    max_text_tokens BIGINT,
    max_image_pixels BIGINT,
    max_video_pixels BIGINT,
    pixel_rate BIGINT,
    CHECK(CASE WHEN model='voyage-multimodal-3.5' THEN
        token_limit<=320000 AND max_text_tokens IS NOT NULL AND max_text_tokens BETWEEN 0 AND token_limit
        AND max_image_pixels IS NOT NULL AND max_image_pixels BETWEEN 0 AND 10000000000
        AND max_video_pixels IS NOT NULL AND max_video_pixels BETWEEN 0 AND 10000000000
        AND pixel_rate IS NOT NULL AND pixel_rate BETWEEN 1 AND 1000000000
        AND (max_text_tokens>0 OR max_image_pixels>0 OR max_video_pixels>0)
    ELSE max_text_tokens IS NULL AND max_image_pixels IS NULL
        AND max_video_pixels IS NULL AND pixel_rate IS NULL END)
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
    input_units TEXT[] NOT NULL CHECK(cardinality(input_units) BETWEEN 1 AND 16),
    paid_units TEXT[] NOT NULL CHECK(cardinality(paid_units)<=16 AND paid_units <@ input_units),
    operation_id TEXT NOT NULL CHECK(operation_id IN ('knowledge.embeddings.compute','knowledge.rerank','knowledge.multimodal.compute')),
    source_prepared BOOLEAN NOT NULL,
    model TEXT NOT NULL REFERENCES pipeline.site_architect_voyage_tariffs_v1(model),
    token_limit BIGINT NOT NULL CHECK(token_limit>0),
    rate_micros_per_million BIGINT NOT NULL CHECK(rate_micros_per_million>0),
    reserved_cost BIGINT NOT NULL CHECK(reserved_cost>=0),
    max_text_tokens BIGINT,
    max_image_pixels BIGINT,
    max_video_pixels BIGINT,
    pixel_rate BIGINT,
    multimodal_identity_sha TEXT CHECK(multimodal_identity_sha ~ '^[0-9a-f]{64}$'),
    reused_from_dispatch_key TEXT REFERENCES pipeline.knowledge_vector_paid_dispatches_v2(dispatch_key),
    nonce UUID NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    started_by NAME NOT NULL DEFAULT session_user,
    started_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    result_sha TEXT CHECK(result_sha ~ '^[0-9a-f]{64}$'),
    reference_manifest JSONB,
    ranking_bytes BYTEA CHECK(octet_length(ranking_bytes) BETWEEN 1 AND 524288),
    used_tokens BIGINT,
    actual_cost BIGINT,
    confirmed_at TIMESTAMPTZ,
    PRIMARY KEY(run_id,instance),
    CHECK((reference_manifest IS NOT NULL) =
        (confirmed_at IS NOT NULL AND reused_from_dispatch_key IS NULL
          AND operation_id IN ('knowledge.embeddings.compute','knowledge.multimodal.compute'))),
    CHECK((ranking_bytes IS NOT NULL) =
        (confirmed_at IS NOT NULL AND reused_from_dispatch_key IS NULL
          AND operation_id='knowledge.rerank')),
    CHECK((operation_id='knowledge.rerank') = (model IN ('rerank-3','rerank-3-lite'))),
    CHECK((operation_id='knowledge.multimodal.compute')=(model='voyage-multimodal-3.5')),
    CHECK(CASE WHEN operation_id='knowledge.multimodal.compute' THEN
        token_limit<=320000 AND max_text_tokens IS NOT NULL AND max_text_tokens BETWEEN 0 AND token_limit
        AND max_image_pixels IS NOT NULL AND max_image_pixels>=0
        AND max_video_pixels IS NOT NULL AND max_video_pixels>=0
        AND pixel_rate IS NOT NULL AND pixel_rate>0 AND multimodal_identity_sha IS NOT NULL
    ELSE max_text_tokens IS NULL AND max_image_pixels IS NULL
        AND max_video_pixels IS NULL AND pixel_rate IS NULL AND multimodal_identity_sha IS NULL END),
    CHECK((reused_from_dispatch_key IS NULL AND cardinality(paid_units)>0
           AND reserved_cost=CASE WHEN operation_id='knowledge.multimodal.compute' THEN
               ceil((max_text_tokens::numeric*rate_micros_per_million*1000
                   +(max_image_pixels::numeric+max_video_pixels)*pixel_rate)/1000000000)
               ELSE ceil(token_limit::numeric*rate_micros_per_million/1000000) END)
       OR (cardinality(paid_units)=0 AND reserved_cost=0
           AND (reused_from_dispatch_key IS NULL OR
                (reused_from_dispatch_key<>dispatch_key AND result_sha IS NOT NULL AND actual_cost=0)))),

    CHECK((result_sha IS NULL AND used_tokens IS NULL AND actual_cost IS NULL
           AND confirmed_at IS NULL)
       OR (result_sha IS NOT NULL AND used_tokens BETWEEN 0 AND token_limit
           AND ((cardinality(paid_units)>0 AND used_tokens>0
                 AND (CASE WHEN operation_id='knowledge.multimodal.compute' THEN
                     (reference_manifest#>>'{usage,total_tokens}')::bigint=used_tokens
                     AND (reference_manifest#>>'{usage,text_tokens}')::bigint BETWEEN 0 AND least(used_tokens,max_text_tokens)
                     AND (reference_manifest#>>'{usage,image_pixels}')::bigint BETWEEN 0 AND max_image_pixels
                     AND (reference_manifest#>>'{usage,video_pixels}')::bigint BETWEEN 0 AND max_video_pixels
                     AND actual_cost=ceil(((reference_manifest#>>'{usage,text_tokens}')::numeric*rate_micros_per_million*1000
                        +((reference_manifest#>>'{usage,image_pixels}')::numeric
                        +(reference_manifest#>>'{usage,video_pixels}')::numeric)*pixel_rate)/1000000000)
                     ELSE actual_cost=ceil(used_tokens::numeric*rate_micros_per_million/1000000) END) IS TRUE
                 AND actual_cost BETWEEN 1 AND reserved_cost)
                OR (cardinality(paid_units)=0 AND used_tokens=0 AND actual_cost=0))
           AND confirmed_at IS NOT NULL
           AND used_tokens IS NOT NULL AND actual_cost IS NOT NULL))
);
REVOKE ALL ON pipeline.knowledge_vector_paid_dispatches_v2 FROM PUBLIC;

-- The exact input is independently bound by History; retain only SHA-256.
-- A confirmed original receipt retains its typed locator (no coordinates or
-- request text). The result itself lives in Qdrant.
CREATE INDEX knowledge_vector_paid_exact_request_v2
    ON pipeline.knowledge_vector_paid_dispatches_v2
    (tenant_id,context_key,model,input_sha)
    WHERE reused_from_dispatch_key IS NULL;

-- Unconfirmed overlapping work is never sent again, even if the request
-- grouping or item labels changed. Only digests are retained.
CREATE INDEX knowledge_vector_pending_units_v1
    ON pipeline.knowledge_vector_paid_dispatches_v2 USING GIN (paid_units)
    WHERE confirmed_at IS NULL;

-- Discover previously paid input units only inside an admitted request.
CREATE INDEX knowledge_vector_reuse_items_v1
    ON pipeline.knowledge_vector_paid_dispatches_v2
    USING GIN ((reference_manifest->'items') jsonb_path_ops)
    WHERE reference_manifest IS NOT NULL;

-- Shared identity for discovery and admission; no separate registry.
CREATE FUNCTION pipeline.knowledge_embedding_input_units_v1(p_input JSONB)
RETURNS TEXT[] LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_units TEXT[];
BEGIN
    -- Hash the actual provider input units of the admitted request, not
    -- caller labels, source revisions or the request's batch arrangement.
    -- Contextual documents are indivisible ordered units.
    IF p_input#>>'{corpus,kind}'='text' THEN
        SELECT array_agg(DISTINCT h ORDER BY h) INTO v_units FROM (
            SELECT encode(public.digest(convert_to(jsonb_build_array(
                'knowledge.embedding.unit.v1',p_input->'profile','text',
                item->'text')::text,'UTF8'),'sha256'),'hex') AS h
            FROM jsonb_array_elements(p_input#>'{corpus,items}') item
        ) units;
    ELSIF p_input#>>'{corpus,kind}'='contextual' THEN
        SELECT array_agg(DISTINCT h ORDER BY h) INTO v_units FROM (
            SELECT encode(public.digest(convert_to(jsonb_build_array(
                'knowledge.embedding.unit.v1',p_input->'profile','contextual',
                (SELECT jsonb_agg(chunk.value->'text' ORDER BY chunk.ordinality)
                    FROM jsonb_array_elements(doc->'chunks') WITH ORDINALITY
                        AS chunk(value,ordinality)))::text,'UTF8'),'sha256'),'hex') AS h
            FROM jsonb_array_elements(p_input#>'{corpus,documents}') doc
        ) units;
    ELSE
        RAISE EXCEPTION 'Embedding input units invalid' USING ERRCODE='AV001';
    END IF;
    IF coalesce(cardinality(v_units),0) NOT BETWEEN 1 AND 16
    THEN RAISE EXCEPTION 'Embedding input unit bound exceeded' USING ERRCODE='AV001'; END IF;
    RETURN v_units;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.knowledge_embedding_input_units_v1(JSONB) FROM PUBLIC;

CREATE FUNCTION pipeline.find_knowledge_embedding_reuse_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,
    p_input BYTEA,p_identities JSONB)
RETURNS SETOF JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE b pipeline.operation_dag_business_runs_v1%ROWTYPE;
    v_input JSONB;v_unit TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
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
    IF b.tenant_id IS DISTINCT FROM v_tenant
    THEN RAISE EXCEPTION 'Embedding reuse scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,b.context_key,
        'knowledge.embeddings.compute','knowledge_vector','knowledge.embeddings.compute',
        'knowledge.embedding_request');
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    IF v_input#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR ('topic|'||(v_input#>>'{scope,site_key}')||'|'||(v_input#>>'{scope,topic_key}'))
          IS DISTINCT FROM b.context_key
    THEN RAISE EXCEPTION 'Embedding reuse input scope denied' USING ERRCODE='AV001'; END IF;
    -- Discovery and begin must share one transaction to freeze candidates.
    FOREACH v_unit IN ARRAY pipeline.knowledge_embedding_input_units_v1(v_input) LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended(
            'voyage-embedding-unit|'||jsonb_build_array(v_tenant,b.context_key,v_unit)::text,0));
    END LOOP;
    -- The trusted owner derives identities from admitted request bytes.
    -- Context matching uses document hash and ordinal, not business labels.
    RETURN QUERY
        SELECT DISTINCT picked.reference_manifest
        FROM jsonb_array_elements(p_identities) want
        CROSS JOIN LATERAL (
            SELECT a.reference_manifest
            FROM pipeline.knowledge_vector_paid_dispatches_v2 a
            WHERE a.tenant_id=v_tenant AND a.context_key=b.context_key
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
REVOKE ALL ON FUNCTION pipeline.find_knowledge_embedding_reuse_v1(
    UUID,TEXT,BYTEA,TEXT,BYTEA,JSONB) FROM PUBLIC;

CREATE FUNCTION pipeline.begin_knowledge_embedding_v2(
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
    IF p_model IN ('rerank-3','rerank-3-lite')
       OR v_scope#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_scope#>>'{profile,model}' IS DISTINCT FROM p_model
       OR ('topic|'||(v_scope#>>'{scope,site_key}')||'|'||(v_scope#>>'{scope,topic_key}'))
          IS DISTINCT FROM b.context_key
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
            'voyage-embedding-unit|'||jsonb_build_array(v_tenant,b.context_key,v_unit)::text,0));
    END LOOP;
    SELECT * INTO a FROM pipeline.knowledge_vector_paid_dispatches_v2 x
        WHERE x.tenant_id=v_tenant AND x.context_key=b.context_key AND x.model=p_model
          AND x.reused_from_dispatch_key IS NULL
          AND x.input_sha=v_input_sha AND x.confirmed_at IS NOT NULL
        ORDER BY x.confirmed_at,x.dispatch_key LIMIT 1;
    IF FOUND THEN
        INSERT INTO pipeline.knowledge_vector_paid_dispatches_v2(
            run_id,instance,tenant_id,context_key,parent_run,child_run,dispatch_key,parent_sha,
            input_sha,input_units,paid_units,operation_id,source_prepared,model,token_limit,rate_micros_per_million,reserved_cost,
            reused_from_dispatch_key,result_sha,used_tokens,actual_cost,confirmed_at)
        VALUES(p_run,p_instance,v_tenant,b.context_key,p_parent_run,p_child_run,p_dispatch,v_sha,
            v_input_sha,v_units,ARRAY[]::text[],'knowledge.embeddings.compute',v_source_prepared,p_model,a.token_limit,a.rate_micros_per_million,0,
            a.dispatch_key,a.result_sha,0,0,clock_timestamp());
        RETURN QUERY SELECT 'reused'::text,NULL::uuid,coalesce(a.reused_from_dispatch_key,a.dispatch_key),a.result_sha,
            0::bigint,0::bigint,0::bigint,a.token_limit,a.rate_micros_per_million,a.dispatch_key,a.reference_manifest;
        RETURN;
    END IF;
    IF EXISTS(SELECT 1 FROM pipeline.knowledge_vector_paid_dispatches_v2 x
        WHERE x.tenant_id=v_tenant AND x.context_key=b.context_key AND x.model=p_model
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
            WHERE x.tenant_id=v_tenant AND x.context_key=b.context_key AND x.model=p_model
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
    VALUES(p_run,p_instance,v_tenant,b.context_key,p_parent_run,p_child_run,p_dispatch,v_sha,
        v_input_sha,v_units,v_paid_units,'knowledge.embeddings.compute',v_source_prepared,p_model,t.token_limit,t.rate_micros_per_million,v_reserved)
    RETURNING nonce INTO v_nonce;
    RETURN QUERY SELECT 'started'::text,v_nonce,NULL::text,NULL::text,
        NULL::bigint,NULL::bigint,v_reserved,t.token_limit,t.rate_micros_per_million,NULL::text,NULL::jsonb;
END;
$$;

CREATE FUNCTION pipeline.confirm_knowledge_embedding_v2(
    p_run UUID,p_instance TEXT,p_nonce UUID,p_dispatch TEXT,p_result_sha TEXT,
    p_tokens BIGINT,p_cost BIGINT,p_reference BYTEA)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE a pipeline.knowledge_vector_paid_dispatches_v2%ROWTYPE;
    v_sha TEXT;v_ref JSONB;v_unit TEXT;
BEGIN
    IF NOT pipeline.knowledge_vector_worker_identity_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_nonce IS NULL OR p_dispatch IS NULL OR p_tokens IS NULL OR p_cost IS NULL
       OR coalesce(p_result_sha,'') !~ '^[0-9a-f]{64}$'
       OR coalesce(octet_length(p_reference),0) NOT BETWEEN 1 AND 524288
       OR has_any_column_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','UPDATE')
       OR has_table_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','DELETE')
       OR has_table_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','TRUNCATE')
    THEN RAISE EXCEPTION 'Embedding receipt identity denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    SELECT * INTO STRICT a FROM pipeline.knowledge_vector_paid_dispatches_v2
        WHERE run_id=p_run AND instance=p_instance;
    IF a.operation_id<>'knowledge.embeddings.compute'
       OR a.reused_from_dispatch_key IS NOT NULL OR a.started_by<>session_user
       OR a.tenant_id IS DISTINCT FROM pipeline.current_session_tenant_v1()
       OR a.nonce<>p_nonce OR a.dispatch_key<>p_dispatch OR p_tokens NOT BETWEEN 0 AND a.token_limit
       OR (p_tokens=0) IS DISTINCT FROM (cardinality(a.paid_units)=0)
       OR p_cost<>ceil(p_tokens::numeric*a.rate_micros_per_million/1000000)
       OR p_cost NOT BETWEEN 0 AND a.reserved_cost
    THEN RAISE EXCEPTION 'Embedding send permit or usage denied' USING ERRCODE='AV001'; END IF;
    -- Confirmation uses the same lock order, so a discovery snapshot cannot
    -- race a transition from pending to confirmed.
    FOREACH v_unit IN ARRAY a.input_units LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended(
            'voyage-embedding-unit|'||jsonb_build_array(a.tenant_id,a.context_key,v_unit)::text,0));
    END LOOP;
    v_ref:=convert_from(p_reference,'UTF8')::jsonb;
    IF jsonb_typeof(v_ref) IS DISTINCT FROM 'object'
       OR v_ref->>'origin' IS DISTINCT FROM a.dispatch_key
       OR v_ref->>'request_sha256' IS DISTINCT FROM a.input_sha
       OR v_ref->>'result_sha256' IS DISTINCT FROM p_result_sha
       OR v_ref#>>'{scope,tenant_id}' IS DISTINCT FROM a.tenant_id
       OR ('topic|'||(v_ref#>>'{scope,site_key}')||'|'||(v_ref#>>'{scope,topic_key}'))
          IS DISTINCT FROM a.context_key
       OR v_ref#>>'{profile,model}' IS DISTINCT FROM a.model
       OR jsonb_typeof(v_ref->'items') IS DISTINCT FROM 'array'
       OR jsonb_typeof(v_ref->'points') IS DISTINCT FROM 'array'
       OR (v_ref - ARRAY['scope','profile','origin','request_sha256','result_sha256','items','points']::text[]) <> '{}'::jsonb
       OR jsonb_typeof(v_ref->'scope') IS DISTINCT FROM 'object'
       OR jsonb_typeof(v_ref->'profile') IS DISTINCT FROM 'object'
       OR ((v_ref->'scope') - ARRAY['tenant_id','site_key','topic_key']::text[]) <> '{}'::jsonb
       OR ((v_ref->'profile') - ARRAY['model','dimension','mode']::text[]) <> '{}'::jsonb
       OR coalesce(v_ref#>>'{profile,dimension}','') NOT IN ('256','512','1024','2048')
       OR coalesce(v_ref#>>'{profile,mode}','') NOT IN ('query','document','peer')
    THEN RAISE EXCEPTION 'Embedding receipt manifest identity denied' USING ERRCODE='AV001'; END IF;
    IF jsonb_array_length(v_ref->'items') NOT BETWEEN 1 AND 16
       OR jsonb_array_length(v_ref->'points')<>jsonb_array_length(v_ref->'items')
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(v_ref->'points') WITH ORDINALITY p(value,ordinality)
           WHERE jsonb_typeof(p.value) IS DISTINCT FROM 'object'
              OR (p.value - ARRAY['origin','ordinal']::text[]) <> '{}'::jsonb
              OR coalesce(p.value->>'origin','') !~ '^[0-9a-f]{64}$'
              OR coalesce(p.value->>'ordinal','') !~ '^([0-9]|1[0-5])$'
              OR (p.value->>'origin'=a.dispatch_key
                  AND p.value->>'ordinal'<>(p.ordinality-1)::text)
              OR (p.value->>'origin'<>a.dispatch_key AND NOT EXISTS(
                  SELECT 1 FROM pipeline.knowledge_vector_paid_dispatches_v2 old
                  WHERE old.dispatch_key=p.value->>'origin'
                    AND old.tenant_id=a.tenant_id AND old.context_key=a.context_key
                    AND old.model=a.model AND old.confirmed_at IS NOT NULL
                    AND old.reference_manifest->'profile'=v_ref->'profile'
                    AND old.reference_manifest->'points' @> jsonb_build_array(p.value))))
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(v_ref->'items') i WHERE
           jsonb_typeof(i) IS DISTINCT FROM 'object'
           OR (i - ARRAY['key','text_hash','source','context']::text[]) <> '{}'::jsonb
           OR jsonb_typeof(i->'key') IS DISTINCT FROM 'string'
           OR coalesce(i->>'text_hash','') !~ '^[0-9a-f]{64}$'
           OR NOT (i ? 'source' AND i ? 'context')
           OR (i->'source'<>'null'::jsonb AND (
               jsonb_typeof(i->'source') IS DISTINCT FROM 'object'
               OR ((i->'source') - ARRAY['source_key','snapshot_ref','section_id']::text[]) <> '{}'::jsonb
               OR jsonb_typeof(i#>'{source,source_key}') IS DISTINCT FROM 'string'
               OR jsonb_typeof(i#>'{source,snapshot_ref}') IS DISTINCT FROM 'string'
               OR jsonb_typeof(i#>'{source,section_id}') IS DISTINCT FROM 'string'))
           OR (i->'context'<>'null'::jsonb AND (
               jsonb_typeof(i->'context') IS DISTINCT FROM 'object'
               OR ((i->'context') - ARRAY['document_key','document_hash','chunk_order']::text[]) <> '{}'::jsonb
               OR jsonb_typeof(i#>'{context,document_key}') IS DISTINCT FROM 'string'
               OR coalesce(i#>>'{context,document_hash}','') !~ '^[0-9a-f]{64}$'
               OR jsonb_typeof(i#>'{context,chunk_order}') IS DISTINCT FROM 'number')))
    THEN RAISE EXCEPTION 'Embedding receipt manifest fields denied' USING ERRCODE='AV001'; END IF;
    IF a.result_sha IS NOT NULL THEN
        IF a.result_sha<>p_result_sha OR a.used_tokens<>p_tokens OR a.actual_cost<>p_cost
           OR a.reference_manifest IS DISTINCT FROM v_ref
        THEN RAISE EXCEPTION 'Embedding immutable receipt conflict' USING ERRCODE='AV001'; END IF;
        RETURN a.result_sha;
    END IF;
    UPDATE pipeline.knowledge_vector_paid_dispatches_v2
        SET result_sha=p_result_sha,reference_manifest=v_ref,used_tokens=p_tokens,actual_cost=p_cost,
            confirmed_at=clock_timestamp()
        WHERE run_id=p_run AND instance=p_instance RETURNING result_sha INTO v_sha;
    RETURN v_sha;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.begin_knowledge_embedding_v2(
    UUID,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA,TEXT,BOOLEAN,JSONB) FROM PUBLIC;
REVOKE ALL ON FUNCTION pipeline.confirm_knowledge_embedding_v2(
    UUID,TEXT,UUID,TEXT,TEXT,BIGINT,BIGINT,BYTEA) FROM PUBLIC;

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
           JOIN pipeline.knowledge_vector_paid_dispatches_v2 origin
             ON origin.dispatch_key=coalesce(a.reused_from_dispatch_key,a.dispatch_key)
           WHERE origin.reference_manifest=v_ref AND a.tenant_id=v_tenant AND a.context_key=p_context
             AND a.operation_id='knowledge.embeddings.compute'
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

-- Reranking is independent of Qdrant. The same ledger, installed tariff,
-- per-run monetary limit and exact-input fence protect this provider effect.
CREATE FUNCTION pipeline.begin_knowledge_rerank_v1(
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
    v_model:=v_input->>'model';
    IF b.tenant_id IS DISTINCT FROM v_tenant OR b.policy_start_sha256 IS DISTINCT FROM v_sha
       OR b.issued_by=session_user OR coalesce(v_model,'') NOT IN ('rerank-3','rerank-3-lite')
       OR v_input#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR ('topic|'||(v_input#>>'{scope,site_key}')||'|'||(v_input#>>'{scope,topic_key}'))
          IS DISTINCT FROM b.context_key
    THEN RAISE EXCEPTION 'Rerank authorized scope denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO a FROM pipeline.knowledge_vector_paid_dispatches_v2
        WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF a.operation_id<>'knowledge.rerank' OR a.started_by<>session_user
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
        p_run,p_parent_run,p_parent,p_input,p_instance,b.context_key,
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
        'voyage-rerank|'||jsonb_build_array(v_tenant,b.context_key,v_model,v_input_sha)::text,0));
    SELECT * INTO a FROM pipeline.knowledge_vector_paid_dispatches_v2 x
        WHERE x.tenant_id=v_tenant AND x.context_key=b.context_key AND x.model=v_model
          AND x.operation_id='knowledge.rerank' AND x.reused_from_dispatch_key IS NULL
          AND x.input_sha=v_input_sha AND x.confirmed_at IS NOT NULL
        ORDER BY x.confirmed_at,x.dispatch_key LIMIT 1;
    IF FOUND THEN
        INSERT INTO pipeline.knowledge_vector_paid_dispatches_v2(
            run_id,instance,tenant_id,context_key,parent_run,child_run,dispatch_key,parent_sha,
            input_sha,input_units,paid_units,operation_id,source_prepared,model,
            token_limit,rate_micros_per_million,reserved_cost,reused_from_dispatch_key,
            result_sha,used_tokens,actual_cost,confirmed_at)
        VALUES(p_run,p_instance,v_tenant,b.context_key,p_parent_run,p_child_run,p_dispatch,v_sha,
            v_input_sha,ARRAY[v_input_sha],ARRAY[]::text[],'knowledge.rerank',v_source_prepared,v_model,
            a.token_limit,a.rate_micros_per_million,0,a.dispatch_key,a.result_sha,0,0,clock_timestamp());
        RETURN QUERY SELECT 'reused'::text,NULL::uuid,a.ranking_bytes,a.result_sha,
            0::bigint,0::bigint,0::bigint,a.token_limit,a.rate_micros_per_million,a.dispatch_key;
        RETURN;
    END IF;
    IF EXISTS(SELECT 1 FROM pipeline.knowledge_vector_paid_dispatches_v2 x
        WHERE x.tenant_id=v_tenant AND x.context_key=b.context_key AND x.model=v_model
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
    VALUES(p_run,p_instance,v_tenant,b.context_key,p_parent_run,p_child_run,p_dispatch,v_sha,
        v_input_sha,ARRAY[v_input_sha],ARRAY[v_input_sha],'knowledge.rerank',v_source_prepared,v_model,
        t.token_limit,t.rate_micros_per_million,v_reserved)
    RETURNING nonce INTO v_nonce;
    RETURN QUERY SELECT 'started'::text,v_nonce,NULL::bytea,NULL::text,
        NULL::bigint,NULL::bigint,v_reserved,t.token_limit,t.rate_micros_per_million,NULL::text;
END;
$$;

CREATE FUNCTION pipeline.confirm_knowledge_rerank_v1(
    p_run UUID,p_instance TEXT,p_nonce UUID,p_dispatch TEXT,p_result BYTEA,
    p_tokens BIGINT,p_cost BIGINT)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE a pipeline.knowledge_vector_paid_dispatches_v2%ROWTYPE;v_sha TEXT;v_result JSONB;
BEGIN
    IF NOT pipeline.knowledge_vector_worker_identity_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_nonce IS NULL OR p_dispatch IS NULL OR p_tokens IS NULL OR p_cost IS NULL
       OR coalesce(octet_length(p_result),0) NOT BETWEEN 1 AND 524288
       OR has_any_column_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','UPDATE')
       OR has_table_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','DELETE')
       OR has_table_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','TRUNCATE')
    THEN RAISE EXCEPTION 'Rerank receipt identity denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    SELECT * INTO STRICT a FROM pipeline.knowledge_vector_paid_dispatches_v2
        WHERE run_id=p_run AND instance=p_instance;
    IF a.operation_id<>'knowledge.rerank' OR a.reused_from_dispatch_key IS NOT NULL
       OR a.started_by<>session_user OR a.tenant_id IS DISTINCT FROM pipeline.current_session_tenant_v1()
       OR a.nonce<>p_nonce OR a.dispatch_key<>p_dispatch OR p_tokens NOT BETWEEN 1 AND a.token_limit
       OR p_cost<>ceil(p_tokens::numeric*a.rate_micros_per_million/1000000)
       OR p_cost NOT BETWEEN 1 AND a.reserved_cost
    THEN RAISE EXCEPTION 'Rerank send permit or usage denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(
        'voyage-rerank|'||jsonb_build_array(a.tenant_id,a.context_key,a.model,a.input_sha)::text,0));
    v_result:=convert_from(p_result,'UTF8')::jsonb;
    IF jsonb_typeof(v_result) IS DISTINCT FROM 'object'
       OR (v_result-ARRAY['scope','model','query_hash','ranked']::text[])<>'{}'::jsonb
       OR v_result->>'model' IS DISTINCT FROM a.model
       OR v_result#>>'{scope,tenant_id}' IS DISTINCT FROM a.tenant_id
       OR ('topic|'||(v_result#>>'{scope,site_key}')||'|'||(v_result#>>'{scope,topic_key}'))
          IS DISTINCT FROM a.context_key
       OR coalesce(v_result->>'query_hash','') !~ '^[0-9a-f]{64}$'
       OR jsonb_typeof(v_result->'ranked') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'Rerank result identity denied' USING ERRCODE='AV001'; END IF;
    IF jsonb_array_length(v_result->'ranked') NOT BETWEEN 1 AND 32
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(v_result->'ranked') item
          WHERE jsonb_typeof(item) IS DISTINCT FROM 'object'
            OR (item-ARRAY['key','text_hash','source','relevance_score']::text[])<>'{}'::jsonb
            OR coalesce(item->>'text_hash','') !~ '^[0-9a-f]{64}$'
            OR coalesce(octet_length(item->>'key'),0) NOT BETWEEN 1 AND 128
            OR jsonb_typeof(item->'relevance_score') IS DISTINCT FROM 'number')
    THEN RAISE EXCEPTION 'Rerank result fields denied' USING ERRCODE='AV001'; END IF;
    v_sha:=encode(public.digest(p_result,'sha256'),'hex');
    IF a.result_sha IS NOT NULL THEN
        IF a.result_sha<>v_sha OR a.ranking_bytes IS DISTINCT FROM p_result
           OR a.used_tokens<>p_tokens OR a.actual_cost<>p_cost
        THEN RAISE EXCEPTION 'Rerank immutable receipt conflict' USING ERRCODE='AV001'; END IF;
        RETURN v_sha;
    END IF;
    UPDATE pipeline.knowledge_vector_paid_dispatches_v2
        SET result_sha=v_sha,ranking_bytes=p_result,used_tokens=p_tokens,actual_cost=p_cost,
            confirmed_at=clock_timestamp()
        WHERE run_id=p_run AND instance=p_instance;
    RETURN v_sha;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.begin_knowledge_rerank_v1(UUID,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA,BOOLEAN) FROM PUBLIC;
REVOKE ALL ON FUNCTION pipeline.confirm_knowledge_rerank_v1(UUID,TEXT,UUID,TEXT,BYTEA,BIGINT,BIGINT) FROM PUBLIC;


-- Same paid-dispatch ledger and per-run budget as text embeddings/rerank.
-- The trusted worker provides canonical typed bytes and derived identities;
-- exact admitted input remains bound independently to the parent History.
CREATE FUNCTION pipeline.begin_knowledge_multimodal_v1(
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
       OR b.issued_by=session_user OR v_context IS DISTINCT FROM b.context_key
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
        p_run,p_parent_run,p_parent,p_input,p_instance,b.context_key,
        'knowledge.multimodal.compute','knowledge_vector','knowledge.multimodal.compute',
        'knowledge.multimodal_request');
    -- Lock actual ordered provider content, not labels or batch composition.
    SELECT array_agg(DISTINCT h ORDER BY h) INTO v_units FROM (
        SELECT encode(public.digest(convert_to(jsonb_build_array(
            'knowledge.multimodal.unit.v1',v_input->'profile',i->'content')::text,'UTF8'),'sha256'),'hex') h
        FROM jsonb_array_elements(v_input->'items') i) units;
    FOREACH v_unit IN ARRAY v_units LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended(
            'voyage-multimodal-unit|'||jsonb_build_array(v_tenant,b.context_key,v_unit)::text,0));
    END LOOP;
    SELECT * INTO a FROM pipeline.knowledge_vector_paid_dispatches_v2
        WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF a.operation_id<>'knowledge.multimodal.compute' OR a.started_by<>session_user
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
        WHERE x.tenant_id=v_tenant AND x.context_key=b.context_key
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
        VALUES(p_run,p_instance,v_tenant,b.context_key,p_parent_run,p_child_run,p_dispatch,v_sha,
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
        WHERE x.tenant_id=v_tenant AND x.context_key=b.context_key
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
    VALUES(p_run,p_instance,v_tenant,b.context_key,p_parent_run,p_child_run,p_dispatch,v_sha,
        v_input_sha,v_units,v_units,'knowledge.multimodal.compute',FALSE,t.model,
        t.token_limit,t.rate_micros_per_million,v_reserved,t.max_text_tokens,t.max_image_pixels,
        t.max_video_pixels,t.pixel_rate,v_identity_sha)
    RETURNING nonce INTO v_nonce;
    RETURN QUERY SELECT 'started'::text,v_nonce,NULL::jsonb,NULL::text,
        NULL::bigint,NULL::bigint,v_reserved,t.token_limit,t.rate_micros_per_million,
        t.max_text_tokens,t.max_image_pixels,t.max_video_pixels,t.pixel_rate,NULL::text;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.begin_knowledge_multimodal_v1(
    UUID,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA,BYTEA,JSONB,BOOLEAN) FROM PUBLIC;

CREATE FUNCTION pipeline.confirm_knowledge_multimodal_v1(
    p_run UUID,p_instance TEXT,p_nonce UUID,p_dispatch TEXT,p_manifest JSONB,p_cost BIGINT)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE a pipeline.knowledge_vector_paid_dispatches_v2%ROWTYPE;
    v_text BIGINT;v_images BIGINT;v_video BIGINT;v_tokens BIGINT;
    v_sha TEXT;v_unit TEXT;v_items JSONB;
BEGIN
    IF NOT pipeline.knowledge_vector_worker_identity_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_nonce IS NULL OR p_dispatch IS NULL OR p_cost IS NULL
       OR coalesce(octet_length(p_manifest::text),0) NOT BETWEEN 1 AND 524288
       OR has_any_column_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','SELECT,INSERT,UPDATE')
       OR has_table_privilege(session_user,'pipeline.knowledge_vector_paid_dispatches_v2','DELETE,TRUNCATE')
    THEN RAISE EXCEPTION 'Multimodal receipt identity denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    SELECT * INTO STRICT a FROM pipeline.knowledge_vector_paid_dispatches_v2
        WHERE run_id=p_run AND instance=p_instance;
    IF a.operation_id<>'knowledge.multimodal.compute' OR a.reused_from_dispatch_key IS NOT NULL
       OR a.started_by<>session_user OR a.tenant_id IS DISTINCT FROM pipeline.current_session_tenant_v1()
       OR a.nonce<>p_nonce OR a.dispatch_key<>p_dispatch
    THEN RAISE EXCEPTION 'Multimodal send permit denied' USING ERRCODE='AV001'; END IF;
    FOREACH v_unit IN ARRAY a.paid_units LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended(
            'voyage-multimodal-unit|'||jsonb_build_array(a.tenant_id,a.context_key,v_unit)::text,0));
    END LOOP;
    v_sha:=p_manifest->>'result_sha256';v_items:=p_manifest->'items';
    IF jsonb_typeof(p_manifest) IS DISTINCT FROM 'object'
       OR (p_manifest-ARRAY['scope','profile','origin','request_sha256','result_sha256','items','usage']::text[])<>'{}'::jsonb
       OR p_manifest->>'origin' IS DISTINCT FROM a.dispatch_key
       OR p_manifest->>'request_sha256' IS DISTINCT FROM a.input_sha
       OR coalesce(v_sha,'') !~ '^[0-9a-f]{64}$'
       OR encode(public.digest(convert_to(jsonb_build_array(
          p_manifest->'scope',p_manifest->'profile',v_items)::text,'UTF8'),'sha256'),'hex')
          IS DISTINCT FROM a.multimodal_identity_sha
       OR jsonb_typeof(p_manifest->'usage') IS DISTINCT FROM 'object'
       OR ((p_manifest->'usage')-ARRAY['text_tokens','image_pixels','video_pixels','total_tokens']::text[])<>'{}'::jsonb
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['text_tokens','image_pixels','video_pixels','total_tokens']) k
           WHERE jsonb_typeof(p_manifest->'usage'->k) IS DISTINCT FROM 'number'
              OR coalesce(p_manifest->'usage'->>k,'') !~ '^[0-9]{1,12}$')
    THEN RAISE EXCEPTION 'Multimodal result identity denied' USING ERRCODE='AV001'; END IF;
    v_text:=(p_manifest#>>'{usage,text_tokens}')::bigint;
    v_images:=(p_manifest#>>'{usage,image_pixels}')::bigint;
    v_video:=(p_manifest#>>'{usage,video_pixels}')::bigint;
    v_tokens:=(p_manifest#>>'{usage,total_tokens}')::bigint;
    IF v_tokens NOT BETWEEN 1 AND a.token_limit
       OR v_text NOT BETWEEN 0 AND least(v_tokens,a.max_text_tokens)
       OR v_images NOT BETWEEN 0 AND a.max_image_pixels OR v_video NOT BETWEEN 0 AND a.max_video_pixels
       OR (v_text>0) IS DISTINCT FROM (EXISTS(SELECT 1 FROM jsonb_array_elements(v_items) i,
           jsonb_array_elements(i->'parts') p WHERE p->>'kind'='text'))
       OR (v_images>0) IS DISTINCT FROM (EXISTS(SELECT 1 FROM jsonb_array_elements(v_items) i,
           jsonb_array_elements(i->'parts') p WHERE p->>'kind'='media' AND p#>>'{asset,format}'<>'mp4'))
       OR (v_video>0) IS DISTINCT FROM (EXISTS(SELECT 1 FROM jsonb_array_elements(v_items) i,
           jsonb_array_elements(i->'parts') p WHERE p->>'kind'='media' AND p#>>'{asset,format}'='mp4'))
       OR p_cost<>ceil((v_text::numeric*a.rate_micros_per_million*1000
           +(v_images::numeric+v_video)*a.pixel_rate)/1000000000)
       OR p_cost NOT BETWEEN 1 AND a.reserved_cost
    THEN RAISE EXCEPTION 'Multimodal usage denied' USING ERRCODE='AV001'; END IF;
    IF a.result_sha IS NOT NULL THEN
        IF a.result_sha<>v_sha OR a.reference_manifest IS DISTINCT FROM p_manifest
           OR a.used_tokens<>v_tokens OR a.actual_cost<>p_cost
        THEN RAISE EXCEPTION 'Multimodal immutable receipt conflict' USING ERRCODE='AV001'; END IF;
        RETURN v_sha;
    END IF;
    UPDATE pipeline.knowledge_vector_paid_dispatches_v2
        SET result_sha=v_sha,reference_manifest=p_manifest,used_tokens=v_tokens,actual_cost=p_cost,
            confirmed_at=clock_timestamp()
        WHERE run_id=p_run AND instance=p_instance;
    RETURN v_sha;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.confirm_knowledge_multimodal_v1(UUID,TEXT,UUID,TEXT,JSONB,BIGINT) FROM PUBLIC;


-- A Qdrant reference is not its own authority. Require the exact immutable
-- original receipt in the same authenticated topic, never a caller hash
-- alone or an unsettled paid attempt.
CREATE FUNCTION pipeline.require_knowledge_multimodal_reference_v1(
    p_reference JSONB,p_context TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.knowledge_vector_worker_identity_v1()
       OR p_context IS NULL OR jsonb_typeof(p_reference) IS DISTINCT FROM 'object'
       OR coalesce(octet_length(p_reference::text),0) NOT BETWEEN 1 AND 524288
       OR p_reference#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR ('topic|'||(p_reference#>>'{scope,site_key}')||'|'||(p_reference#>>'{scope,topic_key}'))
          IS DISTINCT FROM p_context
       OR p_reference#>>'{profile,model}' IS DISTINCT FROM 'voyage-multimodal-3.5'
       OR p_reference#>>'{profile,dimension}' IS DISTINCT FROM '1024'
       OR coalesce(p_reference->>'origin','') !~ '^[0-9a-f]{64}$'
       OR NOT EXISTS(
           SELECT 1 FROM pipeline.knowledge_vector_paid_dispatches_v2 a
           WHERE a.tenant_id=v_tenant AND a.context_key=p_context
             AND a.operation_id='knowledge.multimodal.compute'
             AND a.reused_from_dispatch_key IS NULL AND a.confirmed_at IS NOT NULL
             AND a.dispatch_key=p_reference->>'origin'
             AND a.input_sha=p_reference->>'request_sha256'
             AND a.result_sha=p_reference->>'result_sha256'
             AND a.reference_manifest=p_reference)
    THEN RAISE EXCEPTION 'Multimodal confirmed reference missing' USING ERRCODE='AV001'; END IF;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_knowledge_multimodal_reference_v1(JSONB,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.authorize_multimodal_read_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_reference BYTEA)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_reference JSONB;v_context TEXT;
BEGIN
    IF coalesce(octet_length(p_reference),0) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Multimodal read input denied' USING ERRCODE='AV001'; END IF;
    v_reference:=convert_from(p_reference,'UTF8')::jsonb;
    v_context:='topic|'||(v_reference#>>'{scope,site_key}')||'|'||(v_reference#>>'{scope,topic_key}');
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_reference,p_instance,v_context,
        'knowledge.multimodal.read','knowledge_vector',
        'qdrant.knowledge.multimodal.read','knowledge.multimodal_reference');
    PERFORM pipeline.require_knowledge_multimodal_reference_v1(v_reference,v_context);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_multimodal_read_v1(UUID,TEXT,BYTEA,TEXT,BYTEA) FROM PUBLIC;

-- One authorized statement selects the confirmed original document corpus.
-- No caller-supplied receipt list, offset, Qdrant filter or global item cap.
-- The worker consumes the snapshot in bounded batches; reuse rows and query
-- vectors never become document candidates. This is the confirmed semantic
-- corpus, not yet an assertion of current editorial asset membership.
CREATE FUNCTION pipeline.authorize_multimodal_search_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,
    p_reference BYTEA,p_policy BYTEA)
RETURNS SETOF JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_parent JSONB;v_node JSONB;v_query JSONB;v_policy JSONB;
    v_context TEXT;v_artifact TEXT;v_binding JSONB;v_bytes JSONB;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.knowledge_vector_worker_identity_v1()
       OR p_run IS NULL OR coalesce(octet_length(p_instance),0) NOT BETWEEN 1 AND 128
       OR coalesce(octet_length(p_parent),0) NOT BETWEEN 1 AND 8388608
       OR coalesce(octet_length(p_reference),0) NOT BETWEEN 1 AND 524288
       OR coalesce(octet_length(p_policy),0) NOT BETWEEN 1 AND 4096
    THEN RAISE EXCEPTION 'Multimodal search identity denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_query:=convert_from(p_reference,'UTF8')::jsonb;
    v_policy:=convert_from(p_policy,'UTF8')::jsonb;
    v_context:='topic|'||(v_query#>>'{scope,site_key}')||'|'||(v_query#>>'{scope,topic_key}');
    IF v_query#>>'{profile,mode}' IS DISTINCT FROM 'query'
       OR jsonb_typeof(v_query->'items') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_query->'items')<>1
       OR jsonb_typeof(v_policy) IS DISTINCT FROM 'object'
       OR (v_policy-ARRAY['selection','limit']::text[])<>'{}'::jsonb
       OR coalesce(v_policy->>'selection','') NOT IN ('any','image','video','text')
       OR jsonb_typeof(v_policy->'limit') IS DISTINCT FROM 'number'
       OR coalesce(v_policy->>'limit','') !~ '^([1-9]|[12][0-9]|3[012])$'
       OR v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent#>>'{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent#>>'{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR jsonb_typeof(v_parent#>'{plan,nodes}') IS DISTINCT FROM 'array'
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
           WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'Multimodal search profile or parent denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    IF v_node->'operation' IS DISTINCT FROM '{"id":"knowledge.multimodal.search","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["qdrant.knowledge.multimodal.search"]'::jsonb
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'knowledge_vector'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR ( (v_node->'inputs') - ARRAY['query','policy']::text[] ) IS DISTINCT FROM '{}'::jsonb
    THEN RAISE EXCEPTION 'Multimodal search exact node denied' USING ERRCODE='AV001'; END IF;
    v_artifact:=v_node#>>'{inputs,policy,artifact}';
    SELECT jsonb_agg(get_byte(p_policy,idx) ORDER BY idx) INTO v_bytes
        FROM generate_series(0,octet_length(p_policy)-1) AS bytes(idx);
    IF v_artifact IS NULL
       OR v_node#>'{inputs,policy}' IS DISTINCT FROM jsonb_build_object('source','external','artifact',v_artifact)
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM
          '{"id":"knowledge.multimodal_search_policy","revision":1}'::jsonb
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent#>'{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM v_bytes
    THEN RAISE EXCEPTION 'Multimodal search policy binding denied' USING ERRCODE='AV001'; END IF;
    v_binding:=v_node#>'{inputs,query}';v_artifact:=v_binding->>'artifact';
    IF v_binding->>'source'='external' THEN
        SELECT jsonb_agg(get_byte(p_reference,idx) ORDER BY idx) INTO v_bytes
            FROM generate_series(0,octet_length(p_reference)-1) AS bytes(idx);
        IF v_artifact IS NULL
           OR v_binding IS DISTINCT FROM jsonb_build_object('source','external','artifact',v_artifact)
           OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM
              '{"id":"knowledge.multimodal_reference","revision":1}'::jsonb
           OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent#>'{plan,scope}'
           OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM v_bytes
        THEN RAISE EXCEPTION 'Multimodal search external query binding denied' USING ERRCODE='AV001'; END IF;
    ELSIF v_binding->>'source'='produced' THEN
        IF has_function_privilege(session_user,'pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb)','EXECUTE')
           OR NOT EXISTS(SELECT 1 FROM pipeline.site_architect_produced_inputs_v1 a
               WHERE a.run_id=p_run AND a.instance=p_instance AND a.port='query'
                 AND a.tenant_id=v_tenant AND a.context_key=v_context AND a.parent_run=p_parent_run
                 AND a.parent_sha256=encode(public.digest(p_parent,'sha256'),'hex')
                 AND a.schema_id='knowledge.multimodal_reference' AND a.schema_revision=1
                 AND a.input_sha256=encode(public.digest(p_reference,'sha256'),'hex')
                 AND a.recorded_by<>session_user
                 AND v_binding=jsonb_build_object('source','produced',
                     'producer',a.producer_evidence->>'producer','port',a.producer_evidence->>'port',
                     'artifact',a.producer_evidence->>'artifact_id'))
        THEN RAISE EXCEPTION 'Multimodal search produced query evidence denied' USING ERRCODE='AV001'; END IF;
    ELSE RAISE EXCEPTION 'Multimodal search query binding denied' USING ERRCODE='AV001';
    END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,v_context,'qdrant.knowledge.multimodal.search');
    PERFORM pipeline.require_knowledge_multimodal_reference_v1(v_query,v_context);
    RETURN QUERY SELECT a.reference_manifest
        FROM pipeline.knowledge_vector_paid_dispatches_v2 a
        WHERE a.tenant_id=v_tenant AND a.context_key=v_context
          AND a.operation_id='knowledge.multimodal.compute'
          AND a.reused_from_dispatch_key IS NULL AND a.confirmed_at IS NOT NULL
          AND a.reference_manifest->'scope'=v_query->'scope'
          AND a.reference_manifest#>>'{profile,mode}'='document'
          AND a.reference_manifest#>>'{profile,model}'=v_query#>>'{profile,model}'
          AND a.reference_manifest#>>'{profile,dimension}'=v_query#>>'{profile,dimension}'
        ORDER BY a.dispatch_key;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_multimodal_search_v1(UUID,TEXT,BYTEA,TEXT,BYTEA,BYTEA) FROM PUBLIC;

COMMIT;
