-- A derived vector read is scoped by the same installed Start policy.
-- Native owner independently verifies the actual two input bindings and
-- reciprocal producer History before calling this exact-operation function.
-- This function grants no Qdrant access or write privileges.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.authorize_source_vector_search_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_context TEXT,
    p_reference BYTEA)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_parent JSONB;v_node JSONB;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR p_run IS NULL OR
       coalesce(octet_length(p_instance),0) NOT BETWEEN 1 AND 128
       OR coalesce(octet_length(p_parent),0) NOT BETWEEN 1 AND 8388608
       OR p_context IS NULL
    THEN RAISE EXCEPTION 'Source vector search identity denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF v_parent#>>'{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent#>>'{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
           WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'Source vector exact parent denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    IF v_node->'operation' IS DISTINCT FROM
          '{"id":"knowledge.source_vectors.search","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM
          '["qdrant.knowledge.source_vectors.search"]'::jsonb
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'knowledge_vector'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       -- JSON extraction must bind before the arithmetic-precedence '-' operator.
       OR ((v_node->'inputs')-'query'-'policy') IS DISTINCT FROM '{}'::jsonb
       OR coalesce(v_node#>>'{inputs,query,source}','') NOT IN ('external','produced')
       OR v_node#>>'{inputs,policy,source}' IS DISTINCT FROM 'external'
    THEN RAISE EXCEPTION 'Source vector exact node denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_knowledge_embedding_reference_v1(p_reference,p_context,FALSE);
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,p_context,'qdrant.knowledge.source_vectors.search');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_source_vector_search_v1(
    UUID,TEXT,BYTEA,TEXT,TEXT,BYTEA) FROM PUBLIC;
-- Independent lexical query against the installed derived corpus. It has
-- no embedding receipt, no Voyage tariff and no paid-dispatch reservation.
CREATE FUNCTION pipeline.authorize_source_text_search_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.knowledge_vector_worker_identity_v1()
       OR coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 131072
    THEN RAISE EXCEPTION 'Source text search identity denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    IF v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR v_req#>>'{profile,mode}' IS DISTINCT FROM 'document'
       OR coalesce(v_req#>>'{profile,model}','') NOT IN
           ('voyage-4-large','voyage-4','voyage-4-lite','voyage-context-4','voyage-code-4')
       OR coalesce(v_req#>>'{profile,dimension}','') NOT IN ('256','512','1024','2048')
       OR coalesce(v_req#>>'{selection,kind}','') NOT IN ('lexical','inspect_index')
       OR (v_req#>>'{selection,kind}'='lexical' AND
           (coalesce(octet_length(v_req#>>'{selection,text}'),0) NOT BETWEEN 1 AND 16384
            OR coalesce(v_req#>>'{selection,limit}','') !~ '^([1-9]|[12][0-9]|3[012])$'))
       OR (v_req#>>'{selection,kind}'='inspect_index' AND
           v_req->'selection' IS DISTINCT FROM '{"kind":"inspect_index"}'::jsonb)
    THEN RAISE EXCEPTION 'Source text search profile denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'knowledge.source_text.search','knowledge_vector',
        'qdrant.knowledge.source_text.search','knowledge.source_text_search');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_source_text_search_v1(
    UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
-- Native discovery consumes only confirmed scoped target and example
-- receipts. It does not reserve a provider call or accept raw vectors.
CREATE FUNCTION pipeline.authorize_source_discovery_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_target JSONB;v_example JSONB;v_context TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.knowledge_vector_worker_identity_v1()
       OR coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Discovery identity denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;v_target:=v_req->'target';
    v_context:='topic|'||(v_target#>>'{scope,site_key}')||'|'||(v_target#>>'{scope,topic_key}');
    IF v_target#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR v_target#>>'{profile,mode}' IS DISTINCT FROM 'query'
       OR jsonb_typeof(v_target->'items') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_target->'items')<>1
       OR jsonb_typeof(v_req->'examples') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_req->'examples') NOT BETWEEN 1 AND 16
       OR jsonb_typeof(v_req->'pairs') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_req->'pairs') NOT BETWEEN 1 AND 8
       OR coalesce(v_req->>'limit','') !~ '^([1-9]|[12][0-9]|3[012])$'
       OR coalesce(v_req->>'freshness','') NOT IN ('current_latest','include_historical')
    THEN RAISE EXCEPTION 'Discovery scope or bounds denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'knowledge.source_vectors.discover','knowledge_vector',
        'qdrant.knowledge.source_vectors.discover','knowledge.source_discovery');
    PERFORM pipeline.require_knowledge_embedding_reference_v1(
        convert_to(v_target::text,'UTF8'),v_context,FALSE);
    FOR v_example IN SELECT value FROM jsonb_array_elements(v_req->'examples') LOOP
        IF v_example->'scope' IS DISTINCT FROM v_target->'scope'
           OR v_example#>>'{profile,mode}' IS DISTINCT FROM 'document'
           OR v_example#>>'{profile,model}' IS DISTINCT FROM v_target#>>'{profile,model}'
           OR v_example#>>'{profile,dimension}' IS DISTINCT FROM v_target#>>'{profile,dimension}'
        THEN RAISE EXCEPTION 'Discovery example profile denied' USING ERRCODE='AV001'; END IF;
        PERFORM pipeline.require_knowledge_embedding_reference_v1(
            convert_to(v_example::text,'UTF8'),v_context,TRUE);
    END LOOP;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_source_discovery_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
-- Analyze exact selected confirmed document or peer references, not an
-- unbounded or silently sampled corpus. No paid reservation.
CREATE FUNCTION pipeline.authorize_source_matrix_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_first JSONB;v_reference JSONB;v_context TEXT;v_count INTEGER:=0;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.knowledge_vector_worker_identity_v1()
       OR coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Source matrix identity denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    IF jsonb_typeof(v_req->'references') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_req->'references') NOT BETWEEN 1 AND 32
       OR coalesce(v_req#>>'{policy,threshold_bps}','') !~ '^(0|[1-9][0-9]{0,3}|10000)$'
    THEN RAISE EXCEPTION 'Source matrix bounds denied' USING ERRCODE='AV001'; END IF;
    v_first:=v_req#>'{references,0}';
    v_context:='topic|'||(v_first#>>'{scope,site_key}')||'|'||(v_first#>>'{scope,topic_key}');
    IF v_first#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_first#>>'{profile,mode}','') NOT IN ('document','peer')
    THEN RAISE EXCEPTION 'Source matrix scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'knowledge.source_vectors.analyze','knowledge_vector',
        'qdrant.knowledge.source_vectors.analyze','knowledge.source_matrix_request');
    FOR v_reference IN SELECT value FROM jsonb_array_elements(v_req->'references') LOOP
        IF v_reference->'scope' IS DISTINCT FROM v_first->'scope'
           OR v_reference->'profile' IS DISTINCT FROM v_first->'profile'
           OR jsonb_typeof(v_reference->'items') IS DISTINCT FROM 'array'
        THEN RAISE EXCEPTION 'Source matrix profile denied' USING ERRCODE='AV001'; END IF;
        v_count:=v_count+jsonb_array_length(v_reference->'items');
        IF v_count>32 THEN RAISE EXCEPTION 'Source matrix item bound exceeded' USING ERRCODE='AV001'; END IF;
        PERFORM pipeline.require_knowledge_embedding_reference_v1(
            convert_to(v_reference::text,'UTF8'),v_context,v_first#>>'{profile,mode}'='document');
    END LOOP;
    IF v_count<2 THEN RAISE EXCEPTION 'Source matrix requires two sections' USING ERRCODE='AV001'; END IF;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_source_matrix_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
