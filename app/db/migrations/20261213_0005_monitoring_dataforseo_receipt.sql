-- Resolve rank_group only from a completed, scope-bound paid SERP receipt.
-- A historical receipt can be read without another provider charge.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.monitoring_dataforseo_serp_basis_v1(
    p_tenant TEXT,p_context TEXT,p_subject TEXT,p_segment TEXT,p_metric TEXT,p_row JSONB)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $body$
DECLARE v_source JSONB:=p_row->'provider_source';v_cmd JSONB;v_output JSONB;v_raw JSONB;
    v_task_id TEXT;v_cost BIGINT;v_time BIGINT;v_depth NUMERIC;
    v_rank NUMERIC;v_raw_rank NUMERIC;v_task JSONB;v_receipt JSONB;
    v_output_bytes BYTEA;v_output_array JSONB;
BEGIN
    IF jsonb_typeof(v_source) IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'DataForSEO rank source shape denied' USING ERRCODE='AV003'; END IF;
    IF v_source->>'kind' IS DISTINCT FROM 'data_for_seo_serp'
       OR (SELECT count(*) FROM jsonb_object_keys(v_source))<>4
       OR jsonb_typeof(v_source->'run_id') IS DISTINCT FROM 'string'
       OR coalesce(v_source->>'run_id','') !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
       OR jsonb_typeof(v_source->'dispatch_key') IS DISTINCT FROM 'string'
       OR coalesce(v_source->>'dispatch_key','') !~ '^[0-9a-f]{64}$'
       OR jsonb_typeof(v_source->'provider_response_hash') IS DISTINCT FROM 'string'
       OR coalesce(v_source->>'provider_response_hash','') !~ '^[0-9a-f]{64}$'
       OR p_row->>'declared_source_reference' IS NOT NULL
       OR p_metric IS DISTINCT FROM 'data_for_seo_organic_rank'
       OR coalesce(p_subject,'') NOT LIKE 'https://%'
    THEN RAISE EXCEPTION 'DataForSEO rank locator denied' USING ERRCODE='AV003'; END IF;
    SELECT convert_from(a.command_bytes,'UTF8')::jsonb,
           convert_from(r.output_bytes,'UTF8')::jsonb,
           convert_from(r.provider_result_raw_bytes,'UTF8')::jsonb,
           r.provider_task_id,r.actual_cost_usd_micros,
           floor(extract(epoch FROM r.committed_at))::bigint,
           convert_from(r.receipt_bytes,'UTF8')::jsonb,r.output_bytes
      INTO v_cmd,v_output,v_raw,v_task_id,v_cost,v_time,v_receipt,v_output_bytes
      FROM pipeline.dataforseo_paid_owner_admissions_v2 a
      JOIN pipeline.dataforseo_paid_owner_receipts_v2 r USING(admission_id)
      JOIN pipeline.dataforseo_paid_owner_posted_tasks_v2 p USING(admission_id)
      JOIN pipeline.dataforseo_paid_owner_attempts_v2 at USING(admission_id)
      JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=a.run_id
      JOIN pipeline.operation_dag_run_governance_v2 g ON g.canonical_run_id=a.run_id
          AND g.parent_workflow_run_id=a.parent_workflow_run_id
      WHERE a.run_id=(v_source->>'run_id')::uuid AND a.dispatch_execution_key=v_source->>'dispatch_key'
        AND a.operation_id='dataforseo.google_organic.search@1' AND a.provider_mode='paid'
        AND a.tenant_id=p_tenant AND a.context_key=p_context
        AND b.tenant_id=p_tenant AND b.context_key=p_context
        AND g.tenant_id=p_tenant AND g.context_key=p_context
        AND b.plan_hash=a.plan_hash AND g.plan_hash=a.plan_hash
        AND b.parent_workflow_id=a.parent_workflow_id AND g.parent_workflow_id=a.parent_workflow_id
        AND g.parent_start_sha256=a.parent_sha256
        AND r.tenant_id=p_tenant AND p.tenant_id=p_tenant AND at.tenant_id=p_tenant
        AND r.command_sha256=a.command_sha256 AND r.dispatch_execution_key=a.dispatch_execution_key
        AND r.provider_task_id=p.provider_task_id
        AND r.actual_cost_usd_micros BETWEEN p.post_reported_cost_usd_micros AND a.max_cost_usd_micros
        AND octet_length(r.provider_result_raw_bytes)<=4194304;
    IF NOT FOUND THEN RAISE EXCEPTION 'DataForSEO paid rank receipt not found in scope' USING ERRCODE='AV003'; END IF;
    -- The durable owner result must contain the same typed bytes in both
    -- its receipt and its output port. Do not accept the SQL stub format.
    SELECT jsonb_agg(get_byte(v_output_bytes,n) ORDER BY n) INTO v_output_array
        FROM generate_series(0,octet_length(v_output_bytes)-1) AS bytes(n);
    IF v_cmd#>>'{scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_cmd#>>'{scope,run_id}' IS DISTINCT FROM v_source->>'run_id'
       OR v_cmd->>'schema_revision' IS DISTINCT FROM '1'
       OR v_output->>'schema_revision' IS DISTINCT FROM '1'
       OR v_output->>'source_status' IS DISTINCT FROM 'serp_discovery_only'
       OR v_output->>'provider_task_id' IS DISTINCT FROM v_task_id
       OR v_output->>'provider_response_hash' IS DISTINCT FROM v_source->>'provider_response_hash'
       OR coalesce(v_output->>'input_hash','') !~ '^[0-9a-f]{64}
       OR v_output->'provider_reported_cost_usd_micros' IS DISTINCT FROM to_jsonb(v_cost)
       OR v_receipt->>'dispatch_execution_key' IS DISTINCT FROM v_source->>'dispatch_key'
       OR v_receipt->'receipt_bytes' IS DISTINCT FROM v_output_array
       OR v_receipt#>'{outputs,organic_serp,payload}' IS DISTINCT FROM v_output_array
       OR v_receipt#>'{outputs,organic_serp,schema}' IS DISTINCT FROM
          '{"id":"dataforseo.google_organic.discovery","revision":1}'::jsonb
       OR v_receipt#>'{outputs,organic_serp,scope}' IS DISTINCT FROM v_cmd->'scope'
       OR jsonb_typeof(v_cmd->'depth') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_cmd->'location_code') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_cmd->'language_code') IS DISTINCT FROM 'string'
       OR jsonb_typeof(v_cmd->'keyword') IS DISTINCT FROM 'string'
       OR p_segment IS DISTINCT FROM ('dataforseo:organic:'||(v_cmd->>'location_code')||':'
           ||(v_cmd->>'language_code')||':depth='||(v_cmd->>'depth')||':keyword='||(v_cmd->>'keyword'))
       OR v_time<=0 OR v_time IS DISTINCT FROM (p_row#>>'{sample,observed_at_utc_seconds}')::numeric
    THEN RAISE EXCEPTION 'DataForSEO rank receipt or series identity differs' USING ERRCODE='AV003'; END IF;
    v_depth:=(v_cmd->>'depth')::numeric;
    IF v_depth NOT BETWEEN 1 AND 100 OR trunc(v_depth)<>v_depth
       OR jsonb_typeof(v_output->'organic_results') IS DISTINCT FROM 'array'
       OR v_raw->'status_code' IS DISTINCT FROM '20000'::jsonb
       OR jsonb_typeof(v_raw->'tasks') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'DataForSEO rank output shape differs' USING ERRCODE='AV003'; END IF;
    IF jsonb_array_length(v_raw->'tasks')<>1
    THEN RAISE EXCEPTION 'DataForSEO task identity differs' USING ERRCODE='AV003'; END IF;
    v_task:=v_raw#>'{tasks,0}';
    IF v_task->>'id' IS DISTINCT FROM v_task_id OR v_task->'status_code' IS DISTINCT FROM '20000'::jsonb
       OR jsonb_typeof(v_task->'result') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'DataForSEO completed task unavailable' USING ERRCODE='AV003'; END IF;
    -- Existing typed discovery can contain rank_absolute fallback. Refuse
    -- to call it an organic group rank unless the raw provider item agrees.
    SELECT min((h->>'rank')::numeric) INTO v_rank
      FROM jsonb_array_elements(v_output->'organic_results') h
      WHERE h->>'source_url'=p_subject AND jsonb_typeof(h->'rank')='number';
    SELECT min((item->>'rank_group')::numeric) INTO v_raw_rank
      FROM jsonb_array_elements(v_task->'result') result
      CROSS JOIN LATERAL jsonb_array_elements(
          CASE WHEN jsonb_typeof(result->'items')='array' THEN result->'items' ELSE '[]'::jsonb END) item
      WHERE item->>'type'='organic' AND item->>'url'=p_subject
        AND jsonb_typeof(item->'rank_group')='number';
    IF v_rank IS NULL OR v_rank NOT BETWEEN 1 AND v_depth OR trunc(v_rank)<>v_rank
       OR v_rank IS DISTINCT FROM v_raw_rank
       OR v_rank IS DISTINCT FROM (p_row#>>'{sample,value}')::numeric
    THEN RAISE EXCEPTION 'DataForSEO organic rank unavailable or differs' USING ERRCODE='AV003'; END IF;
    RETURN 'confirmed_data_for_seo_serp';
EXCEPTION WHEN invalid_text_representation OR invalid_parameter_value
    THEN RAISE EXCEPTION 'DataForSEO rank receipt encoding invalid' USING ERRCODE='AV003';
END;
$body$;
REVOKE ALL ON FUNCTION pipeline.monitoring_dataforseo_serp_basis_v1(TEXT,TEXT,TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;
COMMIT;

       OR v_output->'provider_reported_cost_usd_micros' IS DISTINCT FROM to_jsonb(v_cost)
       OR v_receipt->>'dispatch_execution_key' IS DISTINCT FROM v_source->>'dispatch_key'
       OR v_receipt->'receipt_bytes' IS DISTINCT FROM v_output_array
       OR v_receipt#>'{outputs,organic_serp,payload}' IS DISTINCT FROM v_output_array
       OR v_receipt#>'{outputs,organic_serp,schema}' IS DISTINCT FROM
          '{"id":"dataforseo.google_organic.discovery","revision":1}'::jsonb
       OR v_receipt#>'{outputs,organic_serp,scope}' IS DISTINCT FROM v_cmd->'scope'
       OR jsonb_typeof(v_cmd->'depth') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_cmd->'location_code') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_cmd->'language_code') IS DISTINCT FROM 'string'
       OR jsonb_typeof(v_cmd->'keyword') IS DISTINCT FROM 'string'
       OR p_segment IS DISTINCT FROM ('dataforseo:organic:'||(v_cmd->>'location_code')||':'
           ||(v_cmd->>'language_code')||':depth='||(v_cmd->>'depth')||':keyword='||(v_cmd->>'keyword'))
       OR v_time<=0 OR v_time IS DISTINCT FROM (p_row#>>'{sample,observed_at_utc_seconds}')::numeric
    THEN RAISE EXCEPTION 'DataForSEO rank receipt or series identity differs' USING ERRCODE='AV003'; END IF;
    v_depth:=(v_cmd->>'depth')::numeric;
    IF v_depth NOT BETWEEN 1 AND 100 OR trunc(v_depth)<>v_depth
       OR jsonb_typeof(v_output->'organic_results') IS DISTINCT FROM 'array'
       OR v_raw->'status_code' IS DISTINCT FROM '20000'::jsonb
       OR jsonb_typeof(v_raw->'tasks') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'DataForSEO rank output shape differs' USING ERRCODE='AV003'; END IF;
    IF jsonb_array_length(v_raw->'tasks')<>1
    THEN RAISE EXCEPTION 'DataForSEO task identity differs' USING ERRCODE='AV003'; END IF;
    v_task:=v_raw#>'{tasks,0}';
    IF v_task->>'id' IS DISTINCT FROM v_task_id OR v_task->'status_code' IS DISTINCT FROM '20000'::jsonb
       OR jsonb_typeof(v_task->'result') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'DataForSEO completed task unavailable' USING ERRCODE='AV003'; END IF;
    -- Existing typed discovery can contain rank_absolute fallback. Refuse
    -- to call it an organic group rank unless the raw provider item agrees.
    SELECT min((h->>'rank')::numeric) INTO v_rank
      FROM jsonb_array_elements(v_output->'organic_results') h
      WHERE h->>'source_url'=p_subject AND jsonb_typeof(h->'rank')='number';
    SELECT min((item->>'rank_group')::numeric) INTO v_raw_rank
      FROM jsonb_array_elements(v_task->'result') result
      CROSS JOIN LATERAL jsonb_array_elements(
          CASE WHEN jsonb_typeof(result->'items')='array' THEN result->'items' ELSE '[]'::jsonb END) item
      WHERE item->>'type'='organic' AND item->>'url'=p_subject
        AND jsonb_typeof(item->'rank_group')='number';
    IF v_rank IS NULL OR v_rank NOT BETWEEN 1 AND v_depth OR trunc(v_rank)<>v_rank
       OR v_rank IS DISTINCT FROM v_raw_rank
       OR v_rank IS DISTINCT FROM (p_row#>>'{sample,value}')::numeric
    THEN RAISE EXCEPTION 'DataForSEO organic rank unavailable or differs' USING ERRCODE='AV003'; END IF;
    RETURN 'confirmed_data_for_seo_serp';
EXCEPTION WHEN invalid_text_representation OR invalid_parameter_value
    THEN RAISE EXCEPTION 'DataForSEO rank receipt encoding invalid' USING ERRCODE='AV003';
END;
$body$;
REVOKE ALL ON FUNCTION pipeline.monitoring_dataforseo_serp_basis_v1(TEXT,TEXT,TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;
COMMIT;
