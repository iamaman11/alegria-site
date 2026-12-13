-- Fresh paid evidence is admitted through the same independent History gate
-- as other Produced inputs. No caller-supplied run/dispatch locator.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.project_monitoring_dataforseo_fresh_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_selection BYTEA,p_observation BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $body$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_context TEXT;v_parent JSONB;v_node JSONB;v_producer JSONB;
    v_operation TEXT;v_provider TEXT;v_port TEXT;v_schema TEXT;
    v_binding JSONB;v_artifact TEXT;v_selection_array JSONB;v_selection JSONB;
    v_proof pipeline.site_architect_produced_inputs_v1%ROWTYPE;
    v_dispatch TEXT;v_output BYTEA;
BEGIN
    IF v_tenant IS NULL OR p_run IS NULL
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_selection IS NULL OR octet_length(p_selection) NOT BETWEEN 1 AND 524288
       OR p_observation IS NULL OR octet_length(p_observation) NOT BETWEEN 1 AND 524288
       OR has_function_privilege(session_user,
           'pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb)','EXECUTE')
    THEN RAISE EXCEPTION 'Fresh paid projection admission denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_selection,'UTF8')::jsonb;
    v_context:=v_input#>>'{scope,context_key}';
    v_selection:=v_input->'selection';
    IF jsonb_typeof(v_input) IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_input))<>2
       OR v_input#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_input->'scope' IS DISTINCT FROM jsonb_build_object('tenant_id',v_tenant,'context_key',v_context)
       OR coalesce(octet_length(v_context),0) NOT BETWEEN 1 AND 512
       OR jsonb_typeof(v_selection) IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Fresh paid projection selection denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent#>>'{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent#>>'{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR jsonb_typeof(v_parent#>'{plan,nodes}') IS DISTINCT FROM 'array'
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
           WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'Fresh paid projection parent denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
      WHERE n->>'instance'=p_instance;
    v_operation:=v_node#>>'{operation,id}';
    CASE v_operation
      WHEN 'monitoring.projection.dataforseo_rank' THEN
        v_provider:='dataforseo.google_organic.search';v_port:='organic_serp';
        v_schema:='dataforseo.google_organic.discovery';
      WHEN 'monitoring.projection.dataforseo_ideas' THEN
        v_provider:='dataforseo.keyword_ideas.discover';v_port:='output';
        v_schema:='dataforseo.keyword_ideas.evidence';
      WHEN 'monitoring.projection.dataforseo_metrics' THEN
        v_provider:='dataforseo.keyword_metrics.query';v_port:='output';
        v_schema:='dataforseo.keyword_metrics.evidence';
      ELSE RAISE EXCEPTION 'Fresh paid projection operation denied' USING ERRCODE='AV001';
    END CASE;
    v_binding:=v_node#>'{inputs,observation}';
    v_artifact:=v_node#>>'{inputs,selection,artifact}';
    SELECT jsonb_agg(get_byte(p_selection,n) ORDER BY n) INTO v_selection_array
      FROM generate_series(0,octet_length(p_selection)-1) AS bytes(n);
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM jsonb_build_object('id',v_operation,'revision',
           CASE WHEN v_operation='monitoring.projection.dataforseo_rank' THEN 2 ELSE 1 END)
       OR v_node->'permitted_effects' IS DISTINCT FROM '["postgres.monitoring.project_dataforseo"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object(
           'selection',jsonb_build_object('source','external','artifact',v_artifact),'observation',v_binding)
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'postgres_store'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM
           '{"id":"monitoring.projection.dataforseo_selection","revision":1}'::jsonb
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent#>'{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM v_selection_array
       OR v_binding->>'source' IS DISTINCT FROM 'produced'
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
           WHERE n->>'instance'=v_binding->>'producer')<>1
    THEN RAISE EXCEPTION 'Fresh paid projection exact node denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,v_context,'postgres.monitoring.project_dataforseo');
    SELECT * INTO v_proof FROM pipeline.site_architect_produced_inputs_v1 a
      WHERE a.run_id=p_run AND a.instance=p_instance AND a.port='observation'
        AND a.tenant_id=v_tenant AND a.context_key=v_context AND a.parent_run=p_parent_run
        AND a.parent_sha256=encode(public.digest(p_parent,'sha256'),'hex')
        AND a.schema_id=v_schema AND a.schema_revision=
            CASE WHEN v_provider='dataforseo.google_organic.search' THEN 2 ELSE 1 END
        AND a.input_sha256=encode(public.digest(p_observation,'sha256'),'hex')
        AND a.recorded_by<>session_user
        AND v_binding=jsonb_build_object('source','produced',
            'producer',a.producer_evidence->>'producer','port',a.producer_evidence->>'port',
            'artifact',a.producer_evidence->>'artifact_id');
    IF NOT FOUND OR v_proof.producer_evidence->>'port' IS DISTINCT FROM v_port
    THEN RAISE EXCEPTION 'Fresh paid projection History evidence denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_producer FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
      WHERE n->>'instance'=v_proof.producer_evidence->>'producer';
    IF v_producer->'operation' IS DISTINCT FROM jsonb_build_object('id',v_provider,'revision',
           CASE WHEN v_provider='dataforseo.google_organic.search' THEN 2 ELSE 1 END)
       OR v_producer->'outputs'->>v_port IS DISTINCT FROM v_proof.producer_evidence->>'artifact_id'
       OR v_parent->'owner_commands'->(v_proof.producer_evidence->>'producer')->>'owner' IS DISTINCT FROM 'dataforseo'
    THEN RAISE EXCEPTION 'Fresh paid projection producer identity denied' USING ERRCODE='AV001'; END IF;
    v_dispatch:=v_proof.producer_evidence->>'dispatch_execution_key';
    SELECT r.output_bytes INTO STRICT v_output
      FROM pipeline.monitoring_dataforseo_paid_receipt_v1(
        v_tenant,v_context,p_run,v_dispatch,v_provider||
          CASE WHEN v_provider='dataforseo.google_organic.search' THEN '@2' ELSE '@1' END) r;
    IF v_output IS DISTINCT FROM p_observation
    THEN RAISE EXCEPTION 'Fresh paid projection receipt bytes differ' USING ERRCODE='AV003'; END IF;
    IF v_provider='dataforseo.google_organic.search' THEN
        IF v_selection->>'kind' IS DISTINCT FROM 'organic_rank'
           OR (SELECT count(*) FROM jsonb_object_keys(v_selection))<>2
           OR jsonb_typeof(v_selection->'url') IS DISTINCT FROM 'string'
        THEN RAISE EXCEPTION 'Fresh rank selection denied' USING ERRCODE='AV001'; END IF;
        RETURN pipeline.monitoring_dataforseo_serp_project_v1(
            v_tenant,v_context,v_selection->>'url',p_run,v_dispatch);
    END IF;
    IF v_selection->>'kind' IS DISTINCT FROM 'monthly_demand'
       OR (SELECT count(*) FROM jsonb_object_keys(v_selection))<>4
       OR jsonb_typeof(v_selection->'keyword') IS DISTINCT FROM 'string'
       OR jsonb_typeof(v_selection->'year') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_selection->'month') IS DISTINCT FROM 'number'
       OR coalesce(v_selection->>'year','') !~ '^[0-9]{4,5}$'
       OR coalesce(v_selection->>'month','') !~ '^[0-9]{1,2}$'
    THEN RAISE EXCEPTION 'Fresh demand selection denied' USING ERRCODE='AV001'; END IF;
    RETURN pipeline.monitoring_dataforseo_demand_project_v1(
        v_tenant,v_context,v_selection->>'keyword',p_run,v_dispatch,
        (v_selection->>'year')::integer,(v_selection->>'month')::integer);
EXCEPTION WHEN invalid_text_representation OR invalid_parameter_value OR numeric_value_out_of_range
    THEN RAISE EXCEPTION 'Fresh paid projection encoding denied' USING ERRCODE='AV001';
END;
$body$;
REVOKE ALL ON FUNCTION pipeline.project_monitoring_dataforseo_fresh_v1(UUID,TEXT,BYTEA,BYTEA,BYTEA,TEXT) FROM PUBLIC;

COMMIT;
