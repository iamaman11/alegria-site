-- Produced-input evidence belongs to the installed policy context. A graph
-- receipt belongs to one exact topic or site. Verify workspace membership
-- without relaxing the receipt, tenant, dispatch or parent-history checks.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE OR REPLACE FUNCTION pipeline.authorize_graph_materialize_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS BYTEA LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_stored BOOLEAN;v_bytes BYTEA;v_req JSONB;v_context TEXT;v_parent JSONB;v_node JSONB;v_binding JSONB;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 458752
       OR coalesce(octet_length(p_parent),0) NOT BETWEEN 1 AND 8388608
    THEN RAISE EXCEPTION 'Graph materialization input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_stored:=coalesce(v_req->'coverage'='{"kind":"stored_revision"}'::jsonb,false);
    IF v_stored AND (v_req->'nodes' IS DISTINCT FROM '[]'::jsonb
                  OR v_req->'edges' IS DISTINCT FROM '[]'::jsonb)
    THEN RAISE EXCEPTION 'Nonempty graph reference' USING ERRCODE='AV001'; END IF;
    v_context:=pipeline.require_knowledge_graph_projection_v1(v_req->'projection',
        CASE WHEN v_stored THEN NULL ELSE p_input END);
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
            WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'Graph materialization node denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_binding:=v_node#>'{inputs,input}';
    IF v_binding->>'source'='external' THEN
        PERFORM pipeline.require_site_architect_single_external_v1(
            p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
            'graph.projection.materialize','graph_neo4j','neo4j.graph.projection.materialize','graph.snapshot');
        IF v_stored THEN
            SELECT r.snapshot_bytes INTO STRICT v_bytes
              FROM pipeline.knowledge_graph_receipts_v1 r
              WHERE r.tenant_id=v_tenant AND r.context_key=v_context AND r.projection=v_req->'projection'
                AND r.snapshot_sha256=encode(public.digest(r.snapshot_bytes,'sha256'),'hex')
              LIMIT 1;
        END IF;
        RETURN v_bytes;
    END IF;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent#>>'{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent#>>'{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR v_node->'operation' IS DISTINCT FROM '{"id":"graph.projection.materialize","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["neo4j.graph.projection.materialize"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('input',v_binding)
       OR v_binding->>'source' IS DISTINCT FROM 'produced'
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'graph_neo4j'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR has_function_privilege(session_user,'pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb)','EXECUTE')
       OR NOT EXISTS(SELECT 1 FROM pipeline.site_architect_produced_inputs_v1 a
            JOIN pipeline.knowledge_graph_receipts_v1 r ON r.run_id=a.run_id
                AND r.instance=a.producer_evidence->>'producer'
                AND r.dispatch_key=a.producer_evidence->>'dispatch_execution_key'
                AND ((NOT v_stored AND r.snapshot_bytes=p_input) OR (v_stored AND r.projection=v_req->'projection'))
                AND r.tenant_id=v_tenant AND r.context_key=v_context
            WHERE a.run_id=p_run AND a.instance=p_instance AND a.port='input'
              AND a.tenant_id=v_tenant AND a.parent_run=p_parent_run
              AND pipeline.site_architect_policy_context_matches_v1(a.context_key,v_context,v_tenant)
              AND a.parent_sha256=encode(public.digest(p_parent,'sha256'),'hex')
              AND a.schema_id='graph.snapshot' AND a.schema_revision=1
              AND a.input_sha256=encode(public.digest(p_input,'sha256'),'hex')
              AND a.recorded_by<>session_user
              AND v_binding=jsonb_build_object('source','produced',
                  'producer',a.producer_evidence->>'producer','port',a.producer_evidence->>'port',
                  'artifact',a.producer_evidence->>'artifact_id'))
    THEN RAISE EXCEPTION 'Graph materialization produced input denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,v_context,'neo4j.graph.projection.materialize');
    IF v_stored THEN
        SELECT r.snapshot_bytes INTO STRICT v_bytes
          FROM pipeline.site_architect_produced_inputs_v1 a
          JOIN pipeline.knowledge_graph_receipts_v1 r ON r.run_id=a.run_id
            AND r.instance=a.producer_evidence->>'producer'
            AND r.dispatch_key=a.producer_evidence->>'dispatch_execution_key'
          WHERE a.run_id=p_run AND a.instance=p_instance AND a.port='input'
            AND a.input_sha256=encode(public.digest(p_input,'sha256'),'hex')
            AND r.tenant_id=v_tenant AND r.context_key=v_context AND r.projection=v_req->'projection'
            AND r.snapshot_sha256=encode(public.digest(r.snapshot_bytes,'sha256'),'hex');
    END IF;
    RETURN v_bytes;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.authorize_graph_selected_revision_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_revision BYTEA,p_selection BYTEA,p_operation TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_projection JSONB;v_context TEXT;v_parent JSONB;v_node JSONB;
    v_binding JSONB;v_artifact TEXT;v_bytes JSONB;v_effect TEXT;v_schema TEXT;
    v_port TEXT:='projection';v_input_schema TEXT:='graph.revision';v_limit INTEGER:=8192;
    v_operation_revision integer:=1;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    CASE p_operation
      WHEN 'graph.neighborhood.read' THEN
        v_effect:='neo4j.graph.neighborhood.read';v_schema:='graph.neighborhood_selection';
      WHEN 'graph.pagerank.analyze' THEN
        v_effect:='neo4j.graph.pagerank.analyze';v_schema:='graph.pagerank_selection';
      WHEN 'graph.communities.analyze' THEN
        v_effect:='neo4j.graph.communities.analyze';v_schema:='graph.community_selection';
      WHEN 'graph.similarity.analyze' THEN
        v_effect:='neo4j.graph.similarity.analyze';v_schema:='graph.similarity_selection';
      WHEN 'graph.impact.analyze' THEN
        v_effect:='neo4j.graph.impact.analyze';v_schema:='graph.impact_selection';
        v_port:='snapshot';v_input_schema:='graph.snapshot';v_limit:=458752;
      WHEN 'graph.links.discover' THEN
        v_effect:='neo4j.graph.links.discover';v_schema:='graph.link_candidate_selection';
      ELSE RAISE EXCEPTION 'Graph selected operation denied' USING ERRCODE='AV001';
    END CASE;
    IF v_tenant IS NULL OR p_run IS NULL OR coalesce(octet_length(p_instance),0) NOT BETWEEN 1 AND 128
       OR coalesce(octet_length(p_parent),0) NOT BETWEEN 1 AND 8388608
       OR coalesce(octet_length(p_revision),0) NOT BETWEEN 1 AND v_limit
       OR coalesce(octet_length(p_selection),0) NOT BETWEEN 1 AND 8192
    THEN RAISE EXCEPTION 'Graph selected revision input denied' USING ERRCODE='AV001'; END IF;
    v_projection:=convert_from(p_revision,'UTF8')::jsonb;
    IF v_port='snapshot' THEN v_projection:=v_projection->'projection'; END IF;
    v_context:=pipeline.require_knowledge_graph_projection_v1(v_projection,NULL);
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent#>>'{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent#>>'{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR jsonb_typeof(v_parent#>'{plan,nodes}') IS DISTINCT FROM 'array'
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
           WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'Graph selected revision parent denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    IF p_operation='graph.neighborhood.read' AND v_node->'operation'->'revision'='2'::jsonb THEN
        v_operation_revision:=2;
    END IF;
    IF v_node->'operation' IS DISTINCT FROM jsonb_build_object('id',p_operation,'revision',v_operation_revision)
       OR v_node->'permitted_effects' IS DISTINCT FROM jsonb_build_array(v_effect)
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'graph_neo4j'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR ((v_node->'inputs')-ARRAY[v_port,'selection']::text[]) IS DISTINCT FROM '{}'::jsonb
    THEN RAISE EXCEPTION 'Graph selected revision exact node denied' USING ERRCODE='AV001'; END IF;
    v_artifact:=v_node#>>'{inputs,selection,artifact}';
    SELECT jsonb_agg(get_byte(p_selection,idx) ORDER BY idx) INTO v_bytes
        FROM generate_series(0,octet_length(p_selection)-1) AS bytes(idx);
    IF v_artifact IS NULL
       OR v_node#>'{inputs,selection}' IS DISTINCT FROM jsonb_build_object('source','external','artifact',v_artifact)
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM jsonb_build_object('id',v_schema,'revision',1)
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent#>'{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM v_bytes
    THEN RAISE EXCEPTION 'Graph selected revision selection binding denied' USING ERRCODE='AV001'; END IF;
    v_binding:=v_node->'inputs'->v_port;v_artifact:=v_binding->>'artifact';
    IF v_binding->>'source'='external' THEN
        SELECT jsonb_agg(get_byte(p_revision,idx) ORDER BY idx) INTO v_bytes
            FROM generate_series(0,octet_length(p_revision)-1) AS bytes(idx);
        IF v_artifact IS NULL
           OR v_binding IS DISTINCT FROM jsonb_build_object('source','external','artifact',v_artifact)
           OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM jsonb_build_object('id',v_input_schema,'revision',1)
           OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent#>'{plan,scope}'
           OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM v_bytes
        THEN RAISE EXCEPTION 'Graph selected revision external revision denied' USING ERRCODE='AV001'; END IF;
    ELSIF v_binding->>'source'='produced' THEN
        IF has_function_privilege(session_user,'pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb)','EXECUTE')
           OR NOT EXISTS(SELECT 1 FROM pipeline.site_architect_produced_inputs_v1 a
               WHERE a.run_id=p_run AND a.instance=p_instance AND a.port=v_port
                 AND a.tenant_id=v_tenant AND a.parent_run=p_parent_run
              AND pipeline.site_architect_policy_context_matches_v1(a.context_key,v_context,v_tenant)
                 AND a.parent_sha256=encode(public.digest(p_parent,'sha256'),'hex')
                 AND a.schema_id=v_input_schema AND a.schema_revision=1
                 AND a.input_sha256=encode(public.digest(p_revision,'sha256'),'hex')
                 AND a.recorded_by<>session_user
                 AND v_binding=jsonb_build_object('source','produced',
                     'producer',a.producer_evidence->>'producer','port',a.producer_evidence->>'port',
                     'artifact',a.producer_evidence->>'artifact_id'))
        THEN RAISE EXCEPTION 'Graph selected revision produced revision denied' USING ERRCODE='AV001'; END IF;
    ELSE RAISE EXCEPTION 'Graph selected revision revision binding denied' USING ERRCODE='AV001';
    END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,v_context,v_effect);
END;
$$;

COMMIT;
