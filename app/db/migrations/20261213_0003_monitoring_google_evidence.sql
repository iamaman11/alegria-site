-- Project Google monitoring measurements from the existing owner ledger.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE monitoring.series_observations_v1
    DROP CONSTRAINT series_observations_v1_evidence_basis_check,
    ADD CONSTRAINT series_observations_v1_evidence_basis_check
        CHECK(evidence_basis IN ('caller_supplied','confirmed_http_probe','confirmed_google_page_speed','confirmed_google_crux'));

-- Private decoder for the byte arrays already stored by the Google owner.
CREATE FUNCTION pipeline.monitoring_google_receipt_json_v1(p_bytes JSONB)
RETURNS JSONB LANGUAGE plpgsql IMMUTABLE SET search_path=pg_catalog AS $$
DECLARE v_hex TEXT;
BEGIN
    IF jsonb_typeof(p_bytes) IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'Monitoring Google receipt bytes denied' USING ERRCODE='AV003'; END IF;
    IF jsonb_array_length(p_bytes) NOT BETWEEN 1 AND 524288
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(p_bytes) b
          WHERE jsonb_typeof(b) IS DISTINCT FROM 'number'
            OR b::text !~ '^(0|[1-9][0-9]{0,2})$'
            OR b::numeric>255)
    THEN RAISE EXCEPTION 'Monitoring Google receipt bytes invalid' USING ERRCODE='AV003'; END IF;
    SELECT string_agg(lpad(to_hex(value::text::integer),2,'0'),'' ORDER BY ord)
        INTO v_hex FROM jsonb_array_elements(p_bytes) WITH ORDINALITY AS b(value,ord);
    RETURN convert_from(decode(v_hex,'hex'),'UTF8')::jsonb;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.monitoring_google_receipt_json_v1(JSONB) FROM PUBLIC;

-- All Google monitoring projections share the exact same scope/ledger gate.
CREATE FUNCTION pipeline.monitoring_google_observation_v1(
    p_tenant TEXT,p_context TEXT,p_operation TEXT,p_schema TEXT,p_resource JSONB,p_source JSONB)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_result JSONB;v_authority JSONB;v_receipt JSONB;v_obs JSONB;
BEGIN
    IF jsonb_typeof(p_source) IS DISTINCT FROM 'object'
       OR jsonb_typeof(p_source->'run_id') IS DISTINCT FROM 'string'
       OR coalesce(p_source->>'run_id','') !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
       OR jsonb_typeof(p_source->'dispatch_key') IS DISTINCT FROM 'string'
       OR coalesce(p_source->>'dispatch_key','') !~ '^[0-9a-f]{64}$'
       OR jsonb_typeof(p_source->'output_hash') IS DISTINCT FROM 'string'
       OR coalesce(p_source->>'output_hash','') !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Google monitoring locator denied' USING ERRCODE='AV003'; END IF;
    SELECT convert_from(r.result_bytes,'UTF8')::jsonb,a.authority INTO v_result,v_authority
      FROM pipeline.google_owner_attempts_v1 a
      JOIN pipeline.google_owner_results_v1 r USING(run_id,instance)
      JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=a.run_id
      JOIN pipeline.operation_dag_run_governance_v2 g ON g.parent_workflow_run_id=a.parent_run
          AND g.canonical_run_id=a.run_id
      WHERE a.dispatch_key=p_source->>'dispatch_key' AND a.run_id=(p_source->>'run_id')::uuid
        AND a.authority->>'operation_id'=p_operation
        AND a.authority->>'tenant_id'=p_tenant AND a.authority->>'context_key'=p_context
        AND a.authority->>'instance'=a.instance AND a.authority->'resource'=p_resource
        AND b.tenant_id=p_tenant AND b.context_key=p_context AND b.policy_revision IS NOT NULL
        AND g.tenant_id=p_tenant AND g.context_key=p_context
        AND r.confirmed_by=a.started_by AND a.started_by<>session_user;
    IF NOT FOUND THEN RAISE EXCEPTION 'Google owner receipt not found in scope' USING ERRCODE='AV003'; END IF;
    IF v_result->>'dispatch_execution_key' IS DISTINCT FROM p_source->>'dispatch_key'
       OR v_result#>>'{outputs,output,schema,id}' IS DISTINCT FROM p_schema
       OR v_result#>>'{outputs,output,schema,revision}' IS DISTINCT FROM '1'
       OR v_result#>>'{outputs,output,scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_result#>>'{outputs,output,scope,run_id}' IS DISTINCT FROM p_source->>'run_id'
    THEN RAISE EXCEPTION 'Google output identity differs' USING ERRCODE='AV003'; END IF;
    v_receipt:=pipeline.monitoring_google_receipt_json_v1(v_result->'receipt_bytes');
    v_obs:=pipeline.monitoring_google_receipt_json_v1(v_result#>'{outputs,output,payload}');
    IF v_receipt->>'dispatch_execution_key' IS DISTINCT FROM p_source->>'dispatch_key'
       OR v_receipt->>'policy_id' IS DISTINCT FROM v_authority->>'policy_id'
       OR v_receipt->>'output_hash' IS DISTINCT FROM p_source->>'output_hash'
       OR v_receipt->>'source' IS DISTINCT FROM 'google_response'
       OR v_obs#>>'{evidence,source}' IS DISTINCT FROM 'google_response'
       OR v_receipt->>'input_hash' IS DISTINCT FROM v_obs#>>'{evidence,input_hash}'
       OR v_receipt->>'response_hash' IS DISTINCT FROM v_obs#>>'{evidence,response_hash}'
       OR jsonb_typeof(v_obs#>'{evidence,http_status}') IS DISTINCT FROM 'number'
       OR (v_obs#>>'{evidence,http_status}')::numeric NOT BETWEEN 200 AND 299
    THEN RAISE EXCEPTION 'Google receipt identity differs' USING ERRCODE='AV003'; END IF;
    RETURN v_obs;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.monitoring_google_observation_v1(TEXT,TEXT,TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;

CREATE FUNCTION pipeline.monitoring_pagespeed_basis_v1(
    p_tenant TEXT,p_context TEXT,p_subject TEXT,p_segment TEXT,p_metric TEXT,p_row JSONB)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_source JSONB:=p_row->'provider_source';v_obs JSONB;v_category TEXT;v_score JSONB;v_strategy TEXT;
    v_version TEXT;v_locale TEXT;v_time NUMERIC;v_observed NUMERIC;
BEGIN
    IF jsonb_typeof(v_source) IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'PageSpeed source shape denied' USING ERRCODE='AV003'; END IF;
    IF v_source->>'kind' IS DISTINCT FROM 'google_page_speed'
       OR (SELECT count(*) FROM jsonb_object_keys(v_source))<>4
       OR p_row->>'declared_source_reference' IS NOT NULL
    THEN RAISE EXCEPTION 'PageSpeed source identity denied' USING ERRCODE='AV003'; END IF;
    v_category:=CASE p_metric WHEN 'lighthouse_performance_ratio' THEN 'performance'
        WHEN 'lighthouse_accessibility_ratio' THEN 'accessibility'
        WHEN 'lighthouse_seo_ratio' THEN 'seo' ELSE NULL END;
    IF v_category IS NULL
    THEN RAISE EXCEPTION 'PageSpeed metric denied' USING ERRCODE='AV003'; END IF;
    v_obs:=pipeline.monitoring_google_observation_v1(p_tenant,p_context,
        'google.pagespeed.audit','google.pagespeed.observation',to_jsonb(p_subject),v_source);
    IF v_obs#>>'{request,url}' IS DISTINCT FROM p_subject
       OR v_obs->>'final_url' IS DISTINCT FROM p_subject
    THEN RAISE EXCEPTION 'PageSpeed URL differs' USING ERRCODE='AV003'; END IF;
    v_strategy:=v_obs#>>'{request,strategy}';v_version:=v_obs->>'lighthouse_version';
    v_locale:=coalesce(v_obs#>>'{request,locale}','');
    IF coalesce(v_strategy,'') NOT IN ('mobile','desktop')
       OR coalesce(v_version,'') !~ '^[A-Za-z0-9._-]{1,64}$'
       OR v_locale !~ '^[A-Za-z0-9-]{0,32}$'
       OR p_segment IS DISTINCT FROM ('lighthouse:'||v_strategy||':'||v_version||':locale='||v_locale)
       OR (v_obs#>'{request,categories}' @> jsonb_build_array(v_category)) IS DISTINCT FROM TRUE
       OR jsonb_typeof(v_obs->'categories') IS DISTINCT FROM 'array'
       OR (SELECT count(*) FROM jsonb_array_elements(v_obs->'categories') c WHERE c->>'category'=v_category)<>1
    THEN RAISE EXCEPTION 'PageSpeed category or segment differs' USING ERRCODE='AV003'; END IF;
    SELECT c->'score' INTO v_score FROM jsonb_array_elements(v_obs->'categories') c
        WHERE c->>'category'=v_category;
    IF jsonb_typeof(v_score) IS DISTINCT FROM 'number'
       OR v_score::numeric NOT BETWEEN 0 AND 1
       OR v_score::numeric IS DISTINCT FROM (p_row#>>'{sample,value}')::numeric
    THEN RAISE EXCEPTION 'PageSpeed score missing or differs' USING ERRCODE='AV003'; END IF;
    IF coalesce(v_obs->>'fetch_time','') !~ 'T.*(Z|[+-][0-9]{2}:[0-9]{2})$'
       OR coalesce(v_obs#>>'{evidence,observed_at_utc}','') !~ 'T.*(Z|[+]00:00)$'
    THEN RAISE EXCEPTION 'PageSpeed observation timezone denied' USING ERRCODE='AV003'; END IF;
    v_time:=extract(epoch FROM (v_obs->>'fetch_time')::timestamptz);
    v_observed:=extract(epoch FROM (v_obs#>>'{evidence,observed_at_utc}')::timestamptz);
    IF v_time<=0 OR v_time>v_observed
       OR floor(v_time) IS DISTINCT FROM (p_row#>>'{sample,observed_at_utc_seconds}')::numeric
    THEN RAISE EXCEPTION 'PageSpeed observation time differs' USING ERRCODE='AV003'; END IF;
    RETURN 'confirmed_google_page_speed';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.monitoring_pagespeed_basis_v1(TEXT,TEXT,TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;

CREATE FUNCTION pipeline.monitoring_crux_basis_v1(
    p_tenant TEXT,p_context TEXT,p_subject TEXT,p_segment TEXT,p_metric TEXT,p_row JSONB)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_source JSONB:=p_row->'provider_source';v_obs JSONB;v_target JSONB;
    v_kind TEXT;v_form TEXT;v_metric TEXT;v_p75 JSONB;v_value NUMERIC;
    v_start TEXT;v_end TEXT;v_time NUMERIC;
BEGIN
    IF jsonb_typeof(v_source) IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'CrUX source shape denied' USING ERRCODE='AV003'; END IF;
    IF v_source->>'kind' IS DISTINCT FROM 'google_crux'
       OR (SELECT count(*) FROM jsonb_object_keys(v_source))<>6
       OR p_row->>'declared_source_reference' IS NOT NULL
       OR p_segment NOT IN ('crux:p75:url:all','crux:p75:url:phone','crux:p75:url:desktop','crux:p75:url:tablet',
           'crux:p75:origin:all','crux:p75:origin:phone','crux:p75:origin:desktop','crux:p75:origin:tablet')
    THEN RAISE EXCEPTION 'CrUX source or segment denied' USING ERRCODE='AV003'; END IF;
    v_kind:=split_part(p_segment,':',3);v_form:=split_part(p_segment,':',4);
    v_target:=jsonb_build_object('kind',v_kind,v_kind,p_subject);
    v_metric:=CASE p_metric WHEN 'crux_lcp_ms' THEN 'largest_contentful_paint'
        WHEN 'crux_inp_ms' THEN 'interaction_to_next_paint'
        WHEN 'crux_cls' THEN 'cumulative_layout_shift' ELSE NULL END;
    IF v_metric IS NULL THEN RAISE EXCEPTION 'CrUX metric denied' USING ERRCODE='AV003'; END IF;
    v_obs:=pipeline.monitoring_google_observation_v1(p_tenant,p_context,
        'google.crux.metrics.query','google.crux.metrics.observation',v_target,v_source);
    IF v_obs#>'{request,target}' IS DISTINCT FROM v_target
       OR v_obs->'observed_target' IS DISTINCT FROM v_target
       OR coalesce(v_obs#>>'{request,form_factor}','all') IS DISTINCT FROM v_form
       OR (v_obs#>'{request,metrics}' @> jsonb_build_array(v_metric)) IS DISTINCT FROM TRUE
       OR jsonb_typeof(v_obs->'metrics') IS DISTINCT FROM 'array'
       OR (SELECT count(*) FROM jsonb_array_elements(v_obs->'metrics') m WHERE m->>'metric'=v_metric)<>1
    THEN RAISE EXCEPTION 'CrUX target, device or metric differs' USING ERRCODE='AV003'; END IF;
    v_start:=v_obs#>>'{collection_period,start_date}';v_end:=v_obs#>>'{collection_period,end_date}';
    IF coalesce(v_start,'') !~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}$'
       OR coalesce(v_end,'') !~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}$'
       OR v_start IS DISTINCT FROM v_source->>'collection_start_date'
       OR v_end IS DISTINCT FROM v_source->>'collection_end_date'
       OR v_start::date>v_end::date
    THEN RAISE EXCEPTION 'CrUX collection period differs' USING ERRCODE='AV003'; END IF;
    SELECT m->'p75' INTO v_p75 FROM jsonb_array_elements(v_obs->'metrics') m WHERE m->>'metric'=v_metric;
    IF jsonb_typeof(v_p75) IS DISTINCT FROM 'string'
       OR coalesce(v_p75#>>'{}','') !~ '^[0-9]+([.][0-9]+)?$'
       OR octet_length(v_p75#>>'{}')>64
    THEN RAISE EXCEPTION 'CrUX percentile unavailable' USING ERRCODE='AV003'; END IF;
    v_value:=(v_p75#>>'{}')::numeric;
    IF (v_metric<>'cumulative_layout_shift' AND trunc(v_value)<>v_value)
       OR v_value IS DISTINCT FROM (p_row#>>'{sample,value}')::numeric
    THEN RAISE EXCEPTION 'CrUX percentile differs' USING ERRCODE='AV003'; END IF;
    -- The observation was retrieved at a UTC instant. Collection dates are
    -- calendar labels; do not pretend their end date is a UTC measurement.
    IF coalesce(v_obs#>>'{evidence,observed_at_utc}','') !~ 'T.*(Z|[+]00:00)$'
    THEN RAISE EXCEPTION 'CrUX observation timezone denied' USING ERRCODE='AV003'; END IF;
    v_time:=extract(epoch FROM (v_obs#>>'{evidence,observed_at_utc}')::timestamptz);
    IF v_time<=0 OR floor(v_time) IS DISTINCT FROM (p_row#>>'{sample,observed_at_utc_seconds}')::numeric
    THEN RAISE EXCEPTION 'CrUX retrieval time differs' USING ERRCODE='AV003'; END IF;
    RETURN 'confirmed_google_crux';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.monitoring_crux_basis_v1(TEXT,TEXT,TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.monitoring_measurement_basis_v1(
    p_tenant TEXT,p_context TEXT,p_subject TEXT,p_segment TEXT,p_metric TEXT,p_row JSONB)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_source JSONB:=p_row->'provider_source';v_observation JSONB;
    v_value NUMERIC;v_status NUMERIC;v_millis NUMERIC;v_latency NUMERIC;
BEGIN
    IF v_source IS NULL OR v_source='null'::jsonb THEN
        RETURN 'caller_supplied';
    END IF;
    IF jsonb_typeof(v_source) IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Monitoring source shape denied' USING ERRCODE='AV003'; END IF;
    IF v_source->>'kind'='google_page_speed' THEN
        RETURN pipeline.monitoring_pagespeed_basis_v1(p_tenant,p_context,p_subject,p_segment,p_metric,p_row);
    ELSIF v_source->>'kind'='google_crux' THEN
        RETURN pipeline.monitoring_crux_basis_v1(p_tenant,p_context,p_subject,p_segment,p_metric,p_row);
    END IF;
    IF v_source->>'kind' IS DISTINCT FROM 'http_probe'
       OR (SELECT count(*) FROM jsonb_object_keys(v_source))<>4
       OR jsonb_typeof(v_source->'run_id') IS DISTINCT FROM 'string'
       OR coalesce(v_source->>'run_id','') !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
       OR jsonb_typeof(v_source->'dispatch_key') IS DISTINCT FROM 'string'
       OR coalesce(v_source->>'dispatch_key','') !~ '^[0-9a-f]{64}$'
       OR jsonb_typeof(v_source->'receipt_sha256') IS DISTINCT FROM 'string'
       OR coalesce(v_source->>'receipt_sha256','') !~ '^[0-9a-f]{64}$'
       OR p_row->>'declared_source_reference' IS NOT NULL
       OR p_segment IS DISTINCT FROM 'https_probe'
       OR p_metric NOT IN ('http_probe_availability','http_probe_latency_ms')
    THEN RAISE EXCEPTION 'Monitoring source identity denied' USING ERRCODE='AV003'; END IF;
    SELECT convert_from(r.result_bytes,'UTF8')::jsonb INTO v_observation
      FROM pipeline.web_owner_attempts_v1 a
      JOIN pipeline.web_owner_receipts_v1 r USING(dispatch_key)
      JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=a.run_id
      JOIN pipeline.operation_dag_run_governance_v2 g ON g.parent_workflow_run_id=a.parent_run
          AND g.canonical_run_id=a.run_id
      WHERE a.dispatch_key=v_source->>'dispatch_key' AND a.run_id=(v_source->>'run_id')::uuid
        AND r.result_sha256=v_source->>'receipt_sha256'
        AND a.operation_id='monitoring.availability.observe'
        AND a.tenant_id=p_tenant AND b.tenant_id=p_tenant AND b.context_key=p_context
        AND g.tenant_id=p_tenant AND g.context_key=p_context
        AND r.confirmed_by=a.started_by AND a.started_by<>session_user;
    IF NOT FOUND THEN RAISE EXCEPTION 'Monitoring owner receipt not found in scope' USING ERRCODE='AV003'; END IF;
    IF v_observation#>>'{request,probe,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_observation#>>'{request,probe,source_url}' IS DISTINCT FROM p_subject
       OR jsonb_typeof(v_observation->'observed_at_utc_millis') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_observation->'http_status') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_observation->'elapsed_ms') IS DISTINCT FROM 'number'
    THEN RAISE EXCEPTION 'Monitoring observation identity differs' USING ERRCODE='AV003'; END IF;
    v_millis:=(v_observation->>'observed_at_utc_millis')::numeric;
    v_status:=(v_observation->>'http_status')::numeric;
    v_latency:=(v_observation->>'elapsed_ms')::numeric;
    IF v_millis<=0 OR v_millis<>trunc(v_millis)
       OR v_status NOT BETWEEN 200 AND 599 OR v_status<>trunc(v_status)
       OR v_status IN (301,302,303,307,308)
       OR v_latency<0 OR v_latency<>trunc(v_latency)
       OR v_observation->>'status' IS DISTINCT FROM
          (CASE WHEN v_status BETWEEN 200 AND 299 THEN 'http_success' ELSE 'http_non_success' END)
       OR floor(v_millis/1000) IS DISTINCT FROM (p_row#>>'{sample,observed_at_utc_seconds}')::numeric
    THEN RAISE EXCEPTION 'Monitoring observation time or status differs' USING ERRCODE='AV003'; END IF;
    v_value:=CASE WHEN p_metric='http_probe_latency_ms' THEN v_latency
        WHEN v_status BETWEEN 200 AND 299 THEN 1 ELSE 0 END;
    IF v_value IS DISTINCT FROM (p_row#>>'{sample,value}')::numeric
    THEN RAISE EXCEPTION 'Monitoring observation value differs' USING ERRCODE='AV003'; END IF;
    RETURN 'confirmed_http_probe';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.monitoring_measurement_basis_v1(TEXT,TEXT,TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;

COMMIT;
