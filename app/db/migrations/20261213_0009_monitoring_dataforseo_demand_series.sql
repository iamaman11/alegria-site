-- Integrate demand into existing typed monitoring storage.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE monitoring.series_observations_v1
    DROP CONSTRAINT series_observations_v1_metric_check,
    ADD CONSTRAINT series_observations_v1_metric_check
        CHECK(metric IN ('http_probe_availability','http_probe_latency_ms',
           'search_console_clicks','search_console_impressions','search_console_ctr_ratio',
           'search_console_position','analytics_sessions','analytics_users',
           'lighthouse_performance_ratio','lighthouse_accessibility_ratio','lighthouse_seo_ratio',
           'crux_lcp_ms','crux_inp_ms','crux_cls','data_for_seo_organic_rank','data_for_seo_monthly_searches')),
    DROP CONSTRAINT series_observations_v1_evidence_basis_check,
    ADD CONSTRAINT series_observations_v1_evidence_basis_check
        CHECK(evidence_basis IN ('caller_supplied','confirmed_http_probe',
            'confirmed_google_page_speed','confirmed_google_crux',
            'confirmed_google_search_console','confirmed_google_analytics','confirmed_data_for_seo_serp','confirmed_data_for_seo_demand'));

CREATE OR REPLACE FUNCTION pipeline.monitoring_request_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_operation TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_request JSONB;v_context TEXT;v_effect TEXT;v_schema TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Monitoring input denied' USING ERRCODE='AV001'; END IF;
    CASE p_operation
      WHEN 'monitoring.observations.persist' THEN
        v_effect:='postgres.monitoring.persist';v_schema:='monitoring.observations.persist_request';
      WHEN 'monitoring.observations.query' THEN
        v_effect:='postgres.monitoring.query';v_schema:='monitoring.observations.query_request';
      ELSE RAISE EXCEPTION 'Monitoring operation denied' USING ERRCODE='AV001';
    END CASE;
    v_request:=convert_from(p_input,'UTF8')::jsonb;
    v_context:=v_request#>>'{scope,context_key}';
    IF v_request#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(octet_length(v_context),0) NOT BETWEEN 1 AND 512
       OR jsonb_typeof(v_request->'identity') IS DISTINCT FROM 'object'
       OR coalesce(octet_length(v_request#>>'{identity,subject}'),0) NOT BETWEEN 1 AND 512
       OR coalesce(octet_length(v_request#>>'{identity,segment}'),0) NOT BETWEEN 1 AND 512
       OR coalesce(v_request#>>'{identity,metric}','') NOT IN ('http_probe_availability','http_probe_latency_ms',
           'search_console_clicks','search_console_impressions','search_console_ctr_ratio',
           'search_console_position','analytics_sessions','analytics_users',
           'lighthouse_performance_ratio','lighthouse_accessibility_ratio','lighthouse_seo_ratio',
           'crux_lcp_ms','crux_inp_ms','crux_cls','data_for_seo_organic_rank','data_for_seo_monthly_searches')
    THEN RAISE EXCEPTION 'Monitoring scope/series denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,p_operation,
        'postgres_store',v_effect,v_schema);
    RETURN v_request;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.monitoring_request_v2(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.persist_monitoring_observations_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_row JSONB;v_tenant TEXT;v_context TEXT;v_subject TEXT;v_segment TEXT;v_metric TEXT;
    v_time BIGINT;v_prev BIGINT:=0;v_value NUMERIC;v_sha TEXT;v_count INTEGER:=0;
    v_result JSONB:='[]'::jsonb;v_receipt JSONB;v_basis TEXT;
    old_receipt monitoring.observation_write_receipts_v1%ROWTYPE;
    stored monitoring.series_observations_v1%ROWTYPE;
BEGIN
    v_req:=pipeline.monitoring_request_v2(p_run,p_parent_run,p_parent,p_input,'monitoring.observations.persist',p_instance);
    IF p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR jsonb_typeof(v_req->'measurements') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'Monitoring write denied' USING ERRCODE='AV001'; END IF;
    IF jsonb_array_length(v_req->'measurements') NOT BETWEEN 1 AND 50
    THEN RAISE EXCEPTION 'Monitoring batch denied' USING ERRCODE='AV001'; END IF;
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO old_receipt FROM monitoring.observation_write_receipts_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF old_receipt.dispatch_key IS DISTINCT FROM p_dispatch OR old_receipt.input_sha256 IS DISTINCT FROM v_sha
        THEN RAISE EXCEPTION 'Monitoring receipt identity conflict' USING ERRCODE='AV001'; END IF;
        RETURN old_receipt.receipt;
    END IF;
    v_tenant:=v_req#>>'{scope,tenant_id}';v_context:=v_req#>>'{scope,context_key}';
    v_subject:=v_req#>>'{identity,subject}';v_segment:=v_req#>>'{identity,segment}';v_metric:=v_req#>>'{identity,metric}';
    PERFORM pg_advisory_xact_lock(hashtextextended(jsonb_build_array('monitoring-series',v_tenant,v_context,v_subject,v_segment,v_metric)::text,0));
    FOR v_row IN SELECT value FROM jsonb_array_elements(v_req->'measurements') LOOP
        IF jsonb_typeof(v_row#>'{sample,observed_at_utc_seconds}') IS DISTINCT FROM 'number'
           OR jsonb_typeof(v_row#>'{sample,value}') IS DISTINCT FROM 'number'
           OR (v_row->'declared_source_reference' IS NOT NULL AND
               jsonb_typeof(v_row->'declared_source_reference') NOT IN ('null','string'))
           OR octet_length(v_row->>'declared_source_reference')>512
        THEN RAISE EXCEPTION 'Monitoring sample denied' USING ERRCODE='AV001'; END IF;
        v_time:=(v_row#>>'{sample,observed_at_utc_seconds}')::bigint;
        v_value:=(v_row#>>'{sample,value}')::numeric;
        IF v_time<=v_prev OR v_value<0
           OR (v_metric='http_probe_availability' AND v_value NOT IN (0,1))
           OR (v_metric IN ('search_console_ctr_ratio','lighthouse_performance_ratio','lighthouse_accessibility_ratio','lighthouse_seo_ratio') AND v_value>1)
           OR (v_metric='search_console_position' AND v_value<1)
           OR (v_metric='data_for_seo_organic_rank' AND (v_value NOT BETWEEN 1 AND 100 OR trunc(v_value)<>v_value))
           OR (v_metric='data_for_seo_monthly_searches' AND (v_value>9007199254740991 OR trunc(v_value)<>v_value))
           OR (v_metric IN ('search_console_clicks','search_console_impressions','analytics_sessions','analytics_users') AND trunc(v_value)<>v_value)
        THEN RAISE EXCEPTION 'Monitoring sample invalid' USING ERRCODE='AV001'; END IF;
        v_prev:=v_time;
        v_basis:=pipeline.monitoring_measurement_basis_v1(v_tenant,v_context,v_subject,v_segment,v_metric,v_row);
        INSERT INTO monitoring.series_observations_v1(tenant_id,context_key,subject,segment,metric,
            observed_at_utc_seconds,measurement,stored_at_utc_seconds,first_dispatch_key,evidence_basis)
        VALUES(v_tenant,v_context,v_subject,v_segment,v_metric,v_time,v_row,
            floor(extract(epoch FROM clock_timestamp()))::bigint,p_dispatch,v_basis)
        ON CONFLICT DO NOTHING;
        SELECT * INTO STRICT stored FROM monitoring.series_observations_v1
          WHERE tenant_id=v_tenant AND context_key=v_context AND subject=v_subject AND segment=v_segment
            AND metric=v_metric AND observed_at_utc_seconds=v_time;
        IF stored.measurement IS DISTINCT FROM v_row OR stored.evidence_basis IS DISTINCT FROM v_basis
        THEN RAISE EXCEPTION 'Monitoring conflicting measurement' USING ERRCODE='AV005'; END IF;
        IF stored.first_dispatch_key=p_dispatch THEN v_count:=v_count+1; END IF;
        v_result:=v_result||jsonb_build_array(jsonb_build_object('measurement',stored.measurement,
            'evidence_basis',stored.evidence_basis,'stored_at_utc_seconds',stored.stored_at_utc_seconds,
            'first_dispatch_key',stored.first_dispatch_key));
    END LOOP;
    v_receipt:=jsonb_build_object('request',v_req,'dispatch_key',p_dispatch,
        'newly_inserted',v_count,'observations',v_result);
    INSERT INTO monitoring.observation_write_receipts_v1(run_id,instance,dispatch_key,input_sha256,receipt)
        VALUES(p_run,p_instance,p_dispatch,v_sha,v_receipt);
    RETURN v_receipt;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.persist_monitoring_observations_v2(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT) FROM PUBLIC;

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
    ELSIF v_source->>'kind'='google_search_console' THEN
        RETURN pipeline.monitoring_search_console_basis_v1(p_tenant,p_context,p_subject,p_segment,p_metric,p_row);
    ELSIF v_source->>'kind'='google_analytics' THEN
        RETURN pipeline.monitoring_analytics_basis_v1(p_tenant,p_context,p_subject,p_segment,p_metric,p_row);
    ELSIF v_source->>'kind'='data_for_seo_serp' THEN
        RETURN pipeline.monitoring_dataforseo_serp_basis_v1(p_tenant,p_context,p_subject,p_segment,p_metric,p_row);
    ELSIF v_source->>'kind'='data_for_seo_demand' THEN
        RETURN pipeline.monitoring_dataforseo_demand_basis_v1(p_tenant,p_context,p_subject,p_segment,p_metric,p_row);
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
       OR jsonb_typeof(v_observation->'elapsed_ms') IS DISTINCT FROM 'number'
    THEN RAISE EXCEPTION 'Monitoring observation identity differs' USING ERRCODE='AV003'; END IF;
    v_millis:=(v_observation->>'observed_at_utc_millis')::numeric;
    v_latency:=(v_observation->>'elapsed_ms')::numeric;
    IF v_millis<=0 OR v_millis<>trunc(v_millis)
       OR v_latency<0 OR v_latency<>trunc(v_latency)
       OR floor(v_millis/1000) IS DISTINCT FROM (p_row#>>'{sample,observed_at_utc_seconds}')::numeric
    THEN RAISE EXCEPTION 'Monitoring observation time differs' USING ERRCODE='AV003'; END IF;
    IF v_observation->>'status'='request_timed_out' THEN
        IF jsonb_typeof(v_observation->'http_status') IS DISTINCT FROM 'null'
           OR v_latency<=0 OR p_metric IS DISTINCT FROM 'http_probe_availability'
        THEN RAISE EXCEPTION 'Timeout cannot supply HTTP status or latency' USING ERRCODE='AV003'; END IF;
        v_value:=0;
    ELSE
        IF jsonb_typeof(v_observation->'http_status') IS DISTINCT FROM 'number'
        THEN RAISE EXCEPTION 'HTTP status missing' USING ERRCODE='AV003'; END IF;
        v_status:=(v_observation->>'http_status')::numeric;
        IF v_status NOT BETWEEN 200 AND 599 OR v_status<>trunc(v_status)
           OR v_status IN (301,302,303,307,308)
           OR v_observation->>'status' IS DISTINCT FROM
              (CASE WHEN v_status BETWEEN 200 AND 299 THEN 'http_success' ELSE 'http_non_success' END)
        THEN RAISE EXCEPTION 'Monitoring observation status differs' USING ERRCODE='AV003'; END IF;
        v_value:=CASE WHEN p_metric='http_probe_latency_ms' THEN v_latency
            WHEN v_status BETWEEN 200 AND 299 THEN 1 ELSE 0 END;
    END IF;
    IF v_value IS DISTINCT FROM (p_row#>>'{sample,value}')::numeric
    THEN RAISE EXCEPTION 'Monitoring observation value differs' USING ERRCODE='AV003'; END IF;
    RETURN 'confirmed_http_probe';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.monitoring_measurement_basis_v1(TEXT,TEXT,TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;

COMMIT;
