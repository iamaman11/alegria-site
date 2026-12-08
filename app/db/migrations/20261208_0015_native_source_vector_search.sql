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
       OR (v_node->'inputs'-'query'-'policy') IS DISTINCT FROM '{}'::jsonb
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
COMMIT;
