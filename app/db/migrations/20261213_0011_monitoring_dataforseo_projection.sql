-- Derive monitoring requests directly from immutable paid receipts.
-- Shared by projection and persistence verification; no provider call or new storage.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.monitoring_dataforseo_serp_project_v1(
    p_tenant TEXT,p_context TEXT,p_subject TEXT,p_run UUID,p_dispatch TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $body$
DECLARE v_cmd JSONB;v_output JSONB;v_raw JSONB;
    v_task_id TEXT;v_cost BIGINT;v_time BIGINT;v_depth NUMERIC;
    v_rank NUMERIC;v_raw_rank NUMERIC;v_task JSONB;v_receipt JSONB;
    v_output_bytes BYTEA;v_output_array JSONB;
BEGIN
    IF p_run IS NULL OR p_run='00000000-0000-0000-0000-000000000000'::uuid
       OR coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$'
       OR coalesce(octet_length(p_subject),0) NOT BETWEEN 1 AND 512
       OR p_subject NOT LIKE 'https://%'
    THEN RAISE EXCEPTION 'DataForSEO projection locator denied' USING ERRCODE='AV003'; END IF;
    SELECT convert_from(r.command_bytes,'UTF8')::jsonb,
           convert_from(r.output_bytes,'UTF8')::jsonb,
           convert_from(r.raw_bytes,'UTF8')::jsonb,
           r.task_id,r.cost,r.commit_seconds,convert_from(r.receipt_bytes,'UTF8')::jsonb,r.output_bytes
      INTO v_cmd,v_output,v_raw,v_task_id,v_cost,v_time,v_receipt,v_output_bytes
      FROM pipeline.monitoring_dataforseo_paid_receipt_v1(p_tenant,p_context,
          p_run,p_dispatch,'dataforseo.google_organic.search@2') r;
    IF NOT FOUND THEN RAISE EXCEPTION 'DataForSEO paid rank receipt not found in scope' USING ERRCODE='AV003'; END IF;
    -- The durable owner result must contain the same typed bytes in both
    -- its receipt and its output port. Do not accept the SQL stub format.
    SELECT jsonb_agg(get_byte(v_output_bytes,n) ORDER BY n) INTO v_output_array
        FROM generate_series(0,octet_length(v_output_bytes)-1) AS bytes(n);
    IF v_cmd#>>'{scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_cmd#>>'{scope,run_id}' IS DISTINCT FROM p_run::text
       OR v_cmd->>'schema_revision' IS DISTINCT FROM '2'
       OR v_output->>'schema_revision' IS DISTINCT FROM '2'
       OR NOT pipeline.dataforseo_serp_target_valid_v2(v_cmd->'target')
       OR v_output->'target' IS DISTINCT FROM v_cmd->'target'
       OR v_output->>'source_status' IS DISTINCT FROM 'serp_discovery_only'
       OR v_output->>'provider_task_id' IS DISTINCT FROM v_task_id
       OR coalesce(v_output->>'provider_response_hash','') !~ '^[0-9a-f]{64}$'
       OR coalesce(v_output->>'input_hash','') !~ '^[0-9a-f]{64}$'
       OR v_output->'provider_reported_cost_usd_micros' IS DISTINCT FROM to_jsonb(v_cost)
       OR v_receipt->>'dispatch_execution_key' IS DISTINCT FROM p_dispatch
       OR v_receipt->'receipt_bytes' IS DISTINCT FROM v_output_array
       OR v_receipt#>'{outputs,organic_serp,payload}' IS DISTINCT FROM v_output_array
       OR v_receipt#>'{outputs,organic_serp,schema}' IS DISTINCT FROM
          '{"id":"dataforseo.google_organic.discovery","revision":2}'::jsonb
       OR v_receipt#>'{outputs,organic_serp,scope}' IS DISTINCT FROM v_cmd->'scope'
       OR jsonb_typeof(v_cmd->'depth') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_cmd->'location_code') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_cmd->'language_code') IS DISTINCT FROM 'string'
       OR jsonb_typeof(v_cmd->'keyword') IS DISTINCT FROM 'string'
       OR v_time<=0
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
       OR (v_task->'data' IS NOT NULL AND v_task->'data' <> 'null'::jsonb AND (
           v_task#>>'{data,device}' IS DISTINCT FROM v_cmd#>>'{target,device}'
           OR v_task#>>'{data,os}' IS DISTINCT FROM v_cmd#>>'{target,os}'
           OR v_task#>>'{data,keyword}' IS DISTINCT FROM v_cmd->>'keyword'
           OR v_task#>>'{data,language_code}' IS DISTINCT FROM v_cmd->>'language_code'
           OR v_task#>'{data,location_code}' IS DISTINCT FROM v_cmd->'location_code'
           OR v_task#>'{data,depth}' IS DISTINCT FROM v_cmd->'depth'))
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
    THEN RAISE EXCEPTION 'DataForSEO organic rank unavailable or differs' USING ERRCODE='AV003'; END IF;
    RETURN jsonb_build_object(
        'scope',jsonb_build_object('tenant_id',p_tenant,'context_key',p_context),
        'identity',jsonb_build_object('subject',p_subject,'segment','dataforseo:organic:'||(v_cmd#>>'{target,device}')||':'||(v_cmd#>>'{target,os}')||':'||(v_cmd->>'location_code')||':'||(v_cmd->>'language_code')||':depth='||(v_cmd->>'depth')||':keyword='||(v_cmd->>'keyword'),
            'metric','data_for_seo_organic_rank'),
        'measurements',jsonb_build_array(jsonb_build_object(
            'sample',jsonb_build_object('observed_at_utc_seconds',v_time,'value',v_rank),
            'declared_source_reference',NULL,
            'provider_source',jsonb_build_object('kind','data_for_seo_serp',
                'run_id',p_run,'dispatch_key',p_dispatch,'provider_response_hash',v_output->>'provider_response_hash'))));
EXCEPTION WHEN invalid_text_representation OR invalid_parameter_value
    THEN RAISE EXCEPTION 'DataForSEO rank receipt encoding invalid' USING ERRCODE='AV003';
END;
$body$;
REVOKE ALL ON FUNCTION pipeline.monitoring_dataforseo_serp_project_v1(TEXT,TEXT,TEXT,UUID,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.monitoring_dataforseo_demand_project_v1(
    p_tenant TEXT,p_context TEXT,p_subject TEXT,p_run UUID,p_dispatch TEXT,p_year INTEGER,p_month INTEGER)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $body$
DECLARE v_cmd JSONB;v_target JSONB;
    v_output JSONB;v_receipt JSONB;v_raw JSONB;v_task JSONB;v_keyword JSONB;v_month_row JSONB;
    v_bytes BYTEA;v_output_array JSONB;v_operation TEXT;v_schema TEXT;
    v_record RECORD;v_value NUMERIC;v_period INTEGER;
BEGIN
    IF p_run IS NULL OR p_run='00000000-0000-0000-0000-000000000000'::uuid
       OR coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$'
       OR coalesce(octet_length(p_subject),0) NOT BETWEEN 1 AND 512
       OR p_year IS NULL OR p_year NOT BETWEEN 2000 AND 65535
       OR p_month IS NULL OR p_month NOT BETWEEN 1 AND 12
    THEN RAISE EXCEPTION 'DataForSEO projection locator denied' USING ERRCODE='AV003'; END IF;
    v_period:=p_year*12+p_month;
    -- The operation is derived from the durable admission, not caller text.
    SELECT a.operation_id INTO v_operation FROM pipeline.dataforseo_paid_owner_admissions_v2 a
      WHERE a.run_id=p_run AND a.dispatch_execution_key=p_dispatch
        AND a.tenant_id=p_tenant AND a.context_key=p_context;
    v_schema:=CASE v_operation WHEN 'dataforseo.keyword_ideas.discover@1' THEN 'dataforseo.keyword_ideas.evidence'
        WHEN 'dataforseo.keyword_metrics.query@1' THEN 'dataforseo.keyword_metrics.evidence' END;
    IF v_schema IS NULL THEN RAISE EXCEPTION 'DataForSEO demand receipt not found in scope' USING ERRCODE='AV003'; END IF;
    SELECT * INTO STRICT v_record FROM pipeline.monitoring_dataforseo_paid_receipt_v1(p_tenant,p_context,
        p_run,p_dispatch,v_operation);
    v_cmd:=convert_from(v_record.command_bytes,'UTF8')::jsonb;v_target:=v_cmd->'target';
    v_bytes:=v_record.output_bytes;v_output:=convert_from(v_bytes,'UTF8')::jsonb;
    v_receipt:=convert_from(v_record.receipt_bytes,'UTF8')::jsonb;
    SELECT jsonb_agg(get_byte(v_bytes,n) ORDER BY n) INTO v_output_array
        FROM generate_series(0,octet_length(v_bytes)-1) AS bytes(n);
    IF v_cmd->>'schema_revision' IS DISTINCT FROM '1'
       OR v_target#>>'{scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_target#>>'{scope,run_id}' IS DISTINCT FROM p_run::text
       OR v_output#>>'{evidence,schema_revision}' IS DISTINCT FROM '1'
       OR v_output#>'{evidence,target}' IS DISTINCT FROM v_target
       OR v_output#>>'{evidence,provider_task_id}' IS DISTINCT FROM v_record.task_id
       OR coalesce(v_output#>>'{evidence,provider_response_hash}','') !~ '^[0-9a-f]{64}$'
       OR v_output#>'{evidence,provider_reported_cost_usd_micros}' IS DISTINCT FROM to_jsonb(v_record.cost)
       OR v_output#>>'{archive,admission_id}' IS DISTINCT FROM v_record.admission_id::text
       OR v_output#>>'{archive,dispatch_execution_key}' IS DISTINCT FROM p_dispatch
       OR coalesce(v_output#>>'{archive,normalized_hash}','') !~ '^[0-9a-f]{64}$'
       OR v_output#>'{archive,raw_bytes}' IS DISTINCT FROM to_jsonb(octet_length(v_record.raw_bytes))
       OR v_receipt->>'dispatch_execution_key' IS DISTINCT FROM p_dispatch
       OR v_receipt->'receipt_bytes' IS DISTINCT FROM v_output_array
       OR v_receipt#>'{outputs,output,payload}' IS DISTINCT FROM v_output_array
       OR v_receipt#>'{outputs,output,schema}' IS DISTINCT FROM jsonb_build_object('id',v_schema,'revision',1)
       OR v_receipt#>'{outputs,output,scope}' IS DISTINCT FROM v_target->'scope'
       OR v_record.commit_seconds<=0
       OR jsonb_typeof(v_target->'location_code') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_target->'language_code') IS DISTINCT FROM 'string'
       OR jsonb_typeof(v_target->'search_partners') IS DISTINCT FROM 'boolean'
       OR v_target#>>'{period,from,year}' IS NULL OR v_target#>>'{period,from,month}' IS NULL
       OR v_target#>>'{period,through,year}' IS NULL OR v_target#>>'{period,through,month}' IS NULL
       OR v_period NOT BETWEEN
          ((v_target#>>'{period,from,year}')::integer*12+(v_target#>>'{period,from,month}')::integer)
          AND ((v_target#>>'{period,through,year}')::integer*12+(v_target#>>'{period,through,month}')::integer)
    THEN RAISE EXCEPTION 'DataForSEO demand receipt or series identity differs' USING ERRCODE='AV003'; END IF;
    v_raw:=convert_from(v_record.raw_bytes,'UTF8')::jsonb;
    IF v_raw->'status_code' IS DISTINCT FROM '20000'::jsonb
       OR jsonb_typeof(v_raw->'tasks') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'DataForSEO demand response unavailable' USING ERRCODE='AV003'; END IF;
    IF jsonb_array_length(v_raw->'tasks')<>1
    THEN RAISE EXCEPTION 'DataForSEO demand task ambiguous' USING ERRCODE='AV003'; END IF;
    v_task:=v_raw#>'{tasks,0}';
    IF v_task->>'id' IS DISTINCT FROM v_record.task_id
       OR v_task->'status_code' IS DISTINCT FROM '20000'::jsonb
       OR v_task->'result_count' IS DISTINCT FROM v_output#>'{evidence,provider_result_count}'
       OR jsonb_typeof(v_task->'result') IS DISTINCT FROM 'array'
       OR v_task#>'{data,location_code}' IS DISTINCT FROM v_target->'location_code'
       OR v_task#>'{data,language_code}' IS DISTINCT FROM v_target->'language_code'
       OR coalesce(v_task#>'{data,search_partners}','false'::jsonb) IS DISTINCT FROM v_target->'search_partners'
       OR v_task#>>'{data,tag}' IS DISTINCT FROM v_output#>>'{evidence,input_hash}'
    THEN RAISE EXCEPTION 'DataForSEO demand task identity differs' USING ERRCODE='AV003'; END IF;
    IF jsonb_array_length(v_task->'result') IS DISTINCT FROM (v_task->>'result_count')::integer
       OR (SELECT count(*) FROM jsonb_array_elements(v_task->'result') k WHERE k->>'keyword'=p_subject)<>1
    THEN RAISE EXCEPTION 'DataForSEO demand keyword unavailable or ambiguous' USING ERRCODE='AV003'; END IF;
    SELECT k INTO v_keyword FROM jsonb_array_elements(v_task->'result') k WHERE k->>'keyword'=p_subject;
    IF (v_keyword->>'location_code' IS NOT NULL AND v_keyword->'location_code' IS DISTINCT FROM v_target->'location_code')
       OR (v_keyword->>'language_code' IS NOT NULL AND v_keyword->'language_code' IS DISTINCT FROM v_target->'language_code')
       OR v_keyword->'search_partners' IS DISTINCT FROM v_target->'search_partners'
       OR jsonb_typeof(v_keyword->'monthly_searches') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'DataForSEO monthly demand unavailable' USING ERRCODE='AV003'; END IF;
    IF (SELECT count(*) FROM jsonb_array_elements(v_keyword->'monthly_searches') m
        WHERE m->'year'=to_jsonb(p_year) AND m->'month'=to_jsonb(p_month))<>1
    THEN RAISE EXCEPTION 'DataForSEO demand month unavailable or ambiguous' USING ERRCODE='AV003'; END IF;
    SELECT m INTO v_month_row FROM jsonb_array_elements(v_keyword->'monthly_searches') m
        WHERE m->'year'=to_jsonb(p_year) AND m->'month'=to_jsonb(p_month);
    IF jsonb_typeof(v_month_row->'search_volume') IS DISTINCT FROM 'number'
    THEN RAISE EXCEPTION 'DataForSEO demand value unavailable' USING ERRCODE='AV003'; END IF;
    v_value:=(v_month_row->>'search_volume')::numeric;
    IF v_value NOT BETWEEN 0 AND 9007199254740991 OR trunc(v_value)<>v_value
    THEN RAISE EXCEPTION 'DataForSEO demand value differs' USING ERRCODE='AV003'; END IF;
    RETURN jsonb_build_object(
        'scope',jsonb_build_object('tenant_id',p_tenant,'context_key',p_context),
        'identity',jsonb_build_object('subject',p_subject,'segment','dataforseo:demand:'||(v_target->>'location_code')||':'||(v_target->>'language_code')||':partners='||(v_target->>'search_partners')||':'||p_year::text||'-'||lpad(p_month::text,2,'0'),
            'metric','data_for_seo_monthly_searches'),
        'measurements',jsonb_build_array(jsonb_build_object(
            'sample',jsonb_build_object('observed_at_utc_seconds',v_record.commit_seconds,'value',v_value),
            'declared_source_reference',NULL,
            'provider_source',jsonb_build_object('kind','data_for_seo_demand',
                'run_id',p_run,'dispatch_key',p_dispatch,'provider_response_hash',v_output#>>'{evidence,provider_response_hash}',
                'normalized_hash',v_output#>>'{archive,normalized_hash}','year',p_year,'month',p_month))));
EXCEPTION WHEN invalid_text_representation OR invalid_parameter_value OR numeric_value_out_of_range
    THEN RAISE EXCEPTION 'DataForSEO demand receipt encoding invalid' USING ERRCODE='AV003';
END;
$body$;
REVOKE ALL ON FUNCTION pipeline.monitoring_dataforseo_demand_project_v1(TEXT,TEXT,TEXT,UUID,TEXT,INTEGER,INTEGER) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.monitoring_dataforseo_serp_basis_v1(
    p_tenant TEXT,p_context TEXT,p_subject TEXT,p_segment TEXT,p_metric TEXT,p_row JSONB)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $body$
DECLARE v_source JSONB:=p_row->'provider_source';v_projected JSONB;v_row JSONB;
BEGIN
    IF jsonb_typeof(v_source) IS DISTINCT FROM 'object'
       OR v_source->>'kind' IS DISTINCT FROM 'data_for_seo_serp'
       OR coalesce(v_source->>'run_id','') !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
       OR coalesce(v_source->>'dispatch_key','') !~ '^[0-9a-f]{64}$'
       OR p_row->>'declared_source_reference' IS NOT NULL
       OR p_metric IS DISTINCT FROM 'data_for_seo_organic_rank'
    THEN RAISE EXCEPTION 'DataForSEO serp locator denied' USING ERRCODE='AV003'; END IF;
    v_projected:=pipeline.monitoring_dataforseo_serp_project_v1(p_tenant,p_context,p_subject,
        (v_source->>'run_id')::uuid,v_source->>'dispatch_key');
    v_row:=v_projected#>'{measurements,0}';
    IF p_segment IS DISTINCT FROM v_projected#>>'{identity,segment}'
       OR v_source IS DISTINCT FROM v_row->'provider_source'
       OR p_row->'sample' IS DISTINCT FROM v_row->'sample'
    THEN RAISE EXCEPTION 'DataForSEO serp measurement differs from receipt' USING ERRCODE='AV003'; END IF;
    RETURN 'confirmed_data_for_seo_serp';
EXCEPTION WHEN invalid_text_representation OR invalid_parameter_value OR numeric_value_out_of_range
    THEN RAISE EXCEPTION 'DataForSEO serp receipt encoding invalid' USING ERRCODE='AV003';
END;
$body$;
REVOKE ALL ON FUNCTION pipeline.monitoring_dataforseo_serp_basis_v1(TEXT,TEXT,TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.monitoring_dataforseo_demand_basis_v1(
    p_tenant TEXT,p_context TEXT,p_subject TEXT,p_segment TEXT,p_metric TEXT,p_row JSONB)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $body$
DECLARE v_source JSONB:=p_row->'provider_source';v_projected JSONB;v_row JSONB;
BEGIN
    IF jsonb_typeof(v_source) IS DISTINCT FROM 'object'
       OR v_source->>'kind' IS DISTINCT FROM 'data_for_seo_demand'
       OR coalesce(v_source->>'run_id','') !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
       OR coalesce(v_source->>'dispatch_key','') !~ '^[0-9a-f]{64}$'
       OR p_row->>'declared_source_reference' IS NOT NULL
       OR p_metric IS DISTINCT FROM 'data_for_seo_monthly_searches'
       OR jsonb_typeof(v_source->'year') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_source->'month') IS DISTINCT FROM 'number'
       OR coalesce(v_source->>'year','') !~ '^[0-9]{4,5}$'
       OR coalesce(v_source->>'month','') !~ '^[0-9]{1,2}$'
    THEN RAISE EXCEPTION 'DataForSEO demand locator denied' USING ERRCODE='AV003'; END IF;
    v_projected:=pipeline.monitoring_dataforseo_demand_project_v1(p_tenant,p_context,p_subject,
        (v_source->>'run_id')::uuid,v_source->>'dispatch_key',(v_source->>'year')::integer,(v_source->>'month')::integer);
    v_row:=v_projected#>'{measurements,0}';
    IF p_segment IS DISTINCT FROM v_projected#>>'{identity,segment}'
       OR v_source IS DISTINCT FROM v_row->'provider_source'
       OR p_row->'sample' IS DISTINCT FROM v_row->'sample'
    THEN RAISE EXCEPTION 'DataForSEO demand measurement differs from receipt' USING ERRCODE='AV003'; END IF;
    RETURN 'confirmed_data_for_seo_demand';
EXCEPTION WHEN invalid_text_representation OR invalid_parameter_value OR numeric_value_out_of_range
    THEN RAISE EXCEPTION 'DataForSEO demand receipt encoding invalid' USING ERRCODE='AV003';
END;
$body$;
REVOKE ALL ON FUNCTION pipeline.monitoring_dataforseo_demand_basis_v1(TEXT,TEXT,TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;

COMMIT;
