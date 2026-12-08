-- Authorize only the actual prepared material and confirmed paid result of
-- the same installed plan. Temporal History independently binds both edges.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.authorize_source_vector_index_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_context TEXT,
    p_request_sha TEXT,p_embeddings_sha TEXT)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_parent JSONB;v_node JSONB;v_compute JSONB;v_prepare JSONB;
    v_compute_id TEXT;v_prepare_id TEXT;v_origin TEXT;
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
    v_compute_id:=v_node#>>'{inputs,embeddings,producer}';
    v_prepare_id:=v_node#>>'{inputs,request,producer}';
    SELECT n INTO STRICT v_compute FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=v_compute_id;
    SELECT n INTO STRICT v_prepare FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=v_prepare_id;
    IF v_node->'operation' IS DISTINCT FROM '{"id":"knowledge.source_vectors.index","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["qdrant.knowledge.source_vectors.index"]'::jsonb
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'knowledge_vector'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_prepare->'operation' IS DISTINCT FROM '{"id":"evidence.sources.prepare_embeddings","revision":1}'::jsonb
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
             AND a.confirmed_at IS NOT NULL)
    THEN RAISE EXCEPTION 'Source index exact paid receipt denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,p_context,'qdrant.knowledge.source_vectors.index');
    SELECT coalesce(a.reused_from_dispatch_key,a.dispatch_key) INTO STRICT v_origin
        FROM pipeline.knowledge_vector_paid_dispatches_v2 a
        WHERE a.run_id=p_run AND a.instance=v_compute_id;
    RETURN v_origin;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_source_vector_index_v1(
    UUID,TEXT,BYTEA,TEXT,TEXT,TEXT,TEXT) FROM PUBLIC;
COMMIT;
