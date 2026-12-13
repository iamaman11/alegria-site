-- Installed-policy read of a previously committed paid receipt.
-- The result has the exact existing monitoring persistence input type.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.project_monitoring_dataforseo_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $body$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_context TEXT;v_source_run UUID;v_dispatch TEXT;v_selection JSONB;
    v_result JSONB;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Paid projection input denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_context:=v_input#>>'{scope,context_key}';
    IF jsonb_typeof(v_input) IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_input))<>4
       OR v_input#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_input->'scope' IS DISTINCT FROM jsonb_build_object('tenant_id',v_tenant,'context_key',v_context)
       OR coalesce(octet_length(v_context),0) NOT BETWEEN 1 AND 512
       OR coalesce(v_input->>'source_run_id','') !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
       OR coalesce(v_input->>'source_dispatch_key','') !~ '^[0-9a-f]{64}$'
       OR jsonb_typeof(v_input->'selection') IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Paid projection scope or locator denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'monitoring.projection.dataforseo_receipt','postgres_store',
        'postgres.monitoring.project_dataforseo','monitoring.projection.dataforseo_request');
    v_source_run:=(v_input->>'source_run_id')::uuid;
    v_dispatch:=v_input->>'source_dispatch_key';
    v_selection:=v_input->'selection';
    CASE v_selection->>'kind'
      WHEN 'organic_rank' THEN
        IF (SELECT count(*) FROM jsonb_object_keys(v_selection))<>2
           OR jsonb_typeof(v_selection->'url') IS DISTINCT FROM 'string'
        THEN RAISE EXCEPTION 'Paid rank selection denied' USING ERRCODE='AV001'; END IF;
        v_result:=pipeline.monitoring_dataforseo_serp_project_v1(
            v_tenant,v_context,v_selection->>'url',v_source_run,v_dispatch);
      WHEN 'monthly_demand' THEN
        IF (SELECT count(*) FROM jsonb_object_keys(v_selection))<>4
           OR jsonb_typeof(v_selection->'keyword') IS DISTINCT FROM 'string'
           OR jsonb_typeof(v_selection->'year') IS DISTINCT FROM 'number'
           OR jsonb_typeof(v_selection->'month') IS DISTINCT FROM 'number'
           OR coalesce(v_selection->>'year','') !~ '^[0-9]{4,5}$'
           OR coalesce(v_selection->>'month','') !~ '^[0-9]{1,2}$'
        THEN RAISE EXCEPTION 'Paid demand selection denied' USING ERRCODE='AV001'; END IF;
        v_result:=pipeline.monitoring_dataforseo_demand_project_v1(
            v_tenant,v_context,v_selection->>'keyword',v_source_run,v_dispatch,
            (v_selection->>'year')::integer,(v_selection->>'month')::integer);
      ELSE RAISE EXCEPTION 'Paid projection metric denied' USING ERRCODE='AV001';
    END CASE;
    RETURN v_result;
EXCEPTION WHEN invalid_text_representation OR invalid_parameter_value OR numeric_value_out_of_range
    THEN RAISE EXCEPTION 'Paid projection input encoding denied' USING ERRCODE='AV001';
END;
$body$;
REVOKE ALL ON FUNCTION pipeline.project_monitoring_dataforseo_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

COMMIT;
