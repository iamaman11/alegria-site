-- Authorize only the actual prepared material and confirmed paid result of
-- an installed plan, including previously verified source material.
-- Temporal History binds Produced edges; External inputs bind exact digests.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.authorize_source_vector_index_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_context TEXT,
    p_request_sha TEXT,p_embeddings_sha TEXT)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_parent JSONB;v_node JSONB;v_compute JSONB;v_prepare JSONB;
    v_compute_id TEXT;v_prepare_id TEXT;v_origin TEXT;
    v_port TEXT;v_schema TEXT;v_sha TEXT;v_artifact TEXT;v_payload JSONB;v_actual_sha TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.knowledge_vector_worker_identity_v1()
       OR p_run IS NULL OR coalesce(octet_length(p_parent),0) NOT BETWEEN 1 AND 8388608
       OR coalesce(octet_length(p_instance),0) NOT BETWEEN 1 AND 128
       OR coalesce(p_request_sha,'') !~ '^[0-9a-f]{64}$'
       OR coalesce(p_embeddings_sha,'') !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Source index identity denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent#>>'{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent#>>'{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
           WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'Source index parent denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    IF v_node->'operation' IS DISTINCT FROM '{"id":"knowledge.source_vectors.index","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["qdrant.knowledge.source_vectors.index"]'::jsonb
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'knowledge_vector'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
    THEN RAISE EXCEPTION 'Source index exact node denied' USING ERRCODE='AV001'; END IF;
    IF v_node#>>'{inputs,request,source}'='external'
       AND v_node#>>'{inputs,embeddings,source}'='external'
    THEN
        IF (v_node->'inputs'-'request'-'embeddings') IS DISTINCT FROM '{}'::jsonb
        THEN RAISE EXCEPTION 'Source index exact input count denied' USING ERRCODE='AV001'; END IF;
        FOREACH v_port IN ARRAY ARRAY['request','embeddings'] LOOP
            v_schema:=CASE v_port WHEN 'request' THEN 'knowledge.embedding_request'
                ELSE 'knowledge.embedding_set' END;
            v_sha:=CASE v_port WHEN 'request' THEN p_request_sha ELSE p_embeddings_sha END;
            v_artifact:=v_node->'inputs'->v_port->>'artifact';
            v_payload:=v_parent->'admitted'->v_artifact->'payload';
            IF v_artifact IS NULL OR v_node->'inputs'->v_port IS DISTINCT FROM
                   jsonb_build_object('source','external','artifact',v_artifact)
               OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM
                   jsonb_build_object('id',v_schema,'revision',1)
               OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent#>'{plan,scope}'
               OR jsonb_typeof(v_payload) IS DISTINCT FROM 'array'
               OR jsonb_array_length(v_payload) NOT BETWEEN 1 AND 524288
               OR EXISTS(SELECT 1 FROM jsonb_array_elements(v_payload) x
                   WHERE jsonb_typeof(x) IS DISTINCT FROM 'number'
                      OR x::text !~ '^(0|[1-9][0-9]{0,2})$'
                      OR (x::text)::numeric>255)
            THEN RAISE EXCEPTION 'Source index exact External artifact denied' USING ERRCODE='AV001'; END IF;
            SELECT encode(public.digest(decode(string_agg(lpad(to_hex(x::int),2,'0'),
                '' ORDER BY ordinal),'hex'),'sha256'),'hex') INTO v_actual_sha
                FROM jsonb_array_elements_text(v_payload) WITH ORDINALITY AS bytes(x,ordinal);
            IF v_actual_sha IS DISTINCT FROM v_sha
            THEN RAISE EXCEPTION 'Source index External digest mismatch' USING ERRCODE='AV001'; END IF;
        END LOOP;
        SELECT coalesce(a.reused_from_dispatch_key,a.dispatch_key) INTO v_origin
            FROM pipeline.knowledge_vector_paid_dispatches_v2 a
            WHERE a.tenant_id=v_tenant AND a.context_key=p_context
              AND a.source_prepared AND a.confirmed_at IS NOT NULL
              AND a.input_sha=p_request_sha AND a.result_sha=p_embeddings_sha
            ORDER BY a.confirmed_at,a.dispatch_key LIMIT 1;
        IF NOT FOUND
        THEN RAISE EXCEPTION 'Source index prior prepared receipt missing' USING ERRCODE='AV001'; END IF;
    ELSE
    v_compute_id:=v_node#>>'{inputs,embeddings,producer}';
    v_prepare_id:=v_node#>>'{inputs,request,producer}';
    SELECT n INTO STRICT v_compute FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=v_compute_id;
    SELECT n INTO STRICT v_prepare FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=v_prepare_id;
    IF v_prepare->'operation' IS DISTINCT FROM '{"id":"evidence.sources.prepare_embeddings","revision":1}'::jsonb
       OR v_compute->'operation' IS DISTINCT FROM '{"id":"knowledge.embeddings.compute","revision":1}'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object(
           'request',jsonb_build_object('source','produced','producer',v_prepare_id,
               'port','output','artifact',v_prepare#>>'{outputs,output}'),
           'embeddings',jsonb_build_object('source','produced','producer',v_compute_id,
               'port','output','artifact',v_compute#>>'{outputs,output}'))
       OR v_compute#>'{inputs,input}' IS DISTINCT FROM v_node#>'{inputs,request}'
       OR NOT EXISTS(SELECT 1 FROM pipeline.knowledge_vector_paid_dispatches_v2 a
           WHERE a.run_id=p_run AND a.instance=v_compute_id AND a.tenant_id=v_tenant
             AND a.context_key=p_context AND a.parent_run=p_parent_run
             AND a.parent_sha=encode(public.digest(p_parent,'sha256'),'hex')
             AND a.input_sha=p_request_sha AND a.result_sha=p_embeddings_sha
             AND a.source_prepared AND a.confirmed_at IS NOT NULL)
    THEN RAISE EXCEPTION 'Source index exact paid receipt denied' USING ERRCODE='AV001'; END IF;
    SELECT coalesce(a.reused_from_dispatch_key,a.dispatch_key) INTO STRICT v_origin
        FROM pipeline.knowledge_vector_paid_dispatches_v2 a
        WHERE a.run_id=p_run AND a.instance=v_compute_id;
    END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,p_context,'qdrant.knowledge.source_vectors.index');
    RETURN v_origin;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_source_vector_index_v1(
    UUID,TEXT,BYTEA,TEXT,TEXT,TEXT,TEXT) FROM PUBLIC;
COMMIT;
