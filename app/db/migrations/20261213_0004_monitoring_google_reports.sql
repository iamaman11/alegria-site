-- Preserve report calendar periods and scope; a reported aggregate is
-- not evidence that the external provider has complete underlying data.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE monitoring.series_observations_v1
    DROP CONSTRAINT series_observations_v1_evidence_basis_check,
    ADD CONSTRAINT series_observations_v1_evidence_basis_check
        CHECK(evidence_basis IN ('caller_supplied','confirmed_http_probe',
            'confirmed_google_page_speed','confirmed_google_crux',
            'confirmed_google_search_console','confirmed_google_analytics'));

-- Calendar dates are inclusive labels in the provider's reporting timezone.
-- Observation time is the retrieval instant, never a reconstructed midnight.
CREATE FUNCTION pipeline.monitoring_report_days_v1(
    p_observation JSONB,p_source JSONB,p_row JSONB)
RETURNS INTEGER LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE v_period JSONB:=p_source->'period';v_start TEXT;v_end TEXT;v_time NUMERIC;
BEGIN
    IF jsonb_typeof(v_period) IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Monitoring report period shape denied' USING ERRCODE='AV003'; END IF;
    v_start:=v_period->>'start_date';v_end:=v_period->>'end_date';
    IF (SELECT count(*) FROM jsonb_object_keys(v_period))<>2
       OR jsonb_typeof(v_period->'start_date') IS DISTINCT FROM 'string'
       OR jsonb_typeof(v_period->'end_date') IS DISTINCT FROM 'string'
       OR coalesce(v_start,'') !~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}$'
       OR coalesce(v_end,'') !~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}$'
       OR v_period IS DISTINCT FROM p_observation#>'{request,dates}'
       OR coalesce(p_observation#>>'{evidence,observed_at_utc}','') !~ 'T.*(Z|[+]00:00)$'
    THEN RAISE EXCEPTION 'Monitoring report period or timezone differs' USING ERRCODE='AV003'; END IF;
    v_time:=extract(epoch FROM (p_observation#>>'{evidence,observed_at_utc}')::timestamptz);
    IF v_start::date>v_end::date OR v_time<=0
       OR floor(v_time) IS DISTINCT FROM (p_row#>>'{sample,observed_at_utc_seconds}')::numeric
    THEN RAISE EXCEPTION 'Monitoring report period or retrieval time differs' USING ERRCODE='AV003'; END IF;
    RETURN v_end::date-v_start::date+1;
EXCEPTION WHEN invalid_datetime_format OR datetime_field_overflow
    THEN RAISE EXCEPTION 'Monitoring report calendar invalid' USING ERRCODE='AV003';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.monitoring_report_days_v1(JSONB,JSONB,JSONB) FROM PUBLIC;

CREATE FUNCTION pipeline.monitoring_search_console_basis_v1(
    p_tenant TEXT,p_context TEXT,p_subject TEXT,p_segment TEXT,p_metric TEXT,p_row JSONB)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_source JSONB:=p_row->'provider_source';v_resource JSONB;v_obs JSONB;
    v_row JSONB;v_key TEXT;v_type TEXT;v_aggregation TEXT;v_days INTEGER;
    v_value NUMERIC;v_clicks NUMERIC;v_impressions NUMERIC;
BEGIN
    IF jsonb_typeof(v_source) IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Search Console source shape denied' USING ERRCODE='AV003'; END IF;
    IF v_source->>'kind' IS DISTINCT FROM 'google_search_console'
       OR (SELECT count(*) FROM jsonb_object_keys(v_source))<>5
       OR p_row->>'declared_source_reference' IS NOT NULL
    THEN RAISE EXCEPTION 'Search Console source identity denied' USING ERRCODE='AV003'; END IF;
    v_resource:=CASE WHEN p_subject LIKE 'sc-domain:%'
        THEN jsonb_build_object('kind','domain','domain',substr(p_subject,11))
        ELSE jsonb_build_object('kind','url_prefix','url',p_subject) END;
    v_key:=CASE p_metric WHEN 'search_console_clicks' THEN 'clicks'
        WHEN 'search_console_impressions' THEN 'impressions'
        WHEN 'search_console_ctr_ratio' THEN 'ctr'
        WHEN 'search_console_position' THEN 'position' ELSE NULL END;
    IF v_key IS NULL THEN RAISE EXCEPTION 'Search Console metric denied' USING ERRCODE='AV003'; END IF;
    v_obs:=pipeline.monitoring_google_observation_v1(p_tenant,p_context,
        'google.search_console.performance.query','google.search_console.performance.observation',
        v_resource,v_source);
    v_type:=v_obs#>>'{request,search_type}';v_aggregation:=v_obs->>'aggregation';
    v_days:=pipeline.monitoring_report_days_v1(v_obs,v_source,p_row);
    -- Only a final unfiltered one-row provider aggregate is an aggregate
    -- monitoring sample. Never sum returned query/page rows or pagination.
    IF v_obs#>'{request,property}' IS DISTINCT FROM v_resource
       OR v_obs#>'{request,dimensions}' IS DISTINCT FROM '[]'::jsonb
       OR v_obs#>'{request,filters}' IS DISTINCT FROM '[]'::jsonb
       OR v_obs#>>'{request,data_state}' IS DISTINCT FROM 'final'
       OR v_obs#>'{request,start_row}' IS DISTINCT FROM '0'::jsonb
       OR v_obs->>'first_incomplete_date' IS NOT NULL OR v_obs->>'first_incomplete_hour' IS NOT NULL
       OR coalesce(v_type,'') NOT IN ('web','image','video','news','discover','google_news')
       OR coalesce(v_aggregation,'') NOT IN ('by_property','by_page')
       OR coalesce(v_obs#>>'{request,aggregation}','') NOT IN ('auto',v_aggregation)
       OR p_segment IS DISTINCT FROM ('gsc:total:'||v_type||':'||v_aggregation||':days='||v_days::text)
       OR jsonb_typeof(v_obs->'rows') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'Search Console aggregate scope differs' USING ERRCODE='AV003'; END IF;
    IF jsonb_array_length(v_obs->'rows')<>1
    THEN RAISE EXCEPTION 'Search Console aggregate unavailable' USING ERRCODE='AV003'; END IF;
    v_row:=v_obs#>'{rows,0}';
    IF v_row->'keys' IS DISTINCT FROM '[]'::jsonb
       OR jsonb_typeof(v_row->'clicks') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_row->'impressions') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_row->v_key) IS DISTINCT FROM 'number'
    THEN RAISE EXCEPTION 'Search Console reported metric unavailable' USING ERRCODE='AV003'; END IF;
    v_clicks:=(v_row->>'clicks')::numeric;v_impressions:=(v_row->>'impressions')::numeric;
    v_value:=(v_row->>v_key)::numeric;
    IF v_clicks<0 OR v_impressions<v_clicks
       OR trunc(v_clicks)<>v_clicks OR trunc(v_impressions)<>v_impressions
       OR v_impressions>9007199254740991
       OR v_value IS DISTINCT FROM (p_row#>>'{sample,value}')::numeric
       OR (v_key='ctr' AND (v_value NOT BETWEEN 0 AND 1 OR v_impressions=0))
       OR (v_key='position' AND (v_value<1 OR v_impressions=0))
    THEN RAISE EXCEPTION 'Search Console reported value differs or undefined' USING ERRCODE='AV003'; END IF;
    RETURN 'confirmed_google_search_console';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.monitoring_search_console_basis_v1(TEXT,TEXT,TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;

CREATE FUNCTION pipeline.monitoring_analytics_basis_v1(
    p_tenant TEXT,p_context TEXT,p_subject TEXT,p_segment TEXT,p_metric TEXT,p_row JSONB)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_source JSONB:=p_row->'provider_source';v_resource JSONB;v_obs JSONB;
    v_coverage JSONB;v_zone TEXT;v_metric TEXT;v_days INTEGER;v_expected_segment TEXT;
    v_header JSONB;v_index BIGINT;v_value TEXT;
BEGIN
    IF jsonb_typeof(v_source) IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'GA4 source shape denied' USING ERRCODE='AV003'; END IF;
    IF v_source->>'kind' IS DISTINCT FROM 'google_analytics'
       OR (SELECT count(*) FROM jsonb_object_keys(v_source))<>6
       OR p_row->>'declared_source_reference' IS NOT NULL
       OR p_subject !~ '^ga4:[1-9][0-9]{0,19}$'
    THEN RAISE EXCEPTION 'GA4 source identity denied' USING ERRCODE='AV003'; END IF;
    v_resource:=to_jsonb(substr(p_subject,5));
    v_metric:=CASE p_metric WHEN 'analytics_sessions' THEN 'sessions'
        WHEN 'analytics_users' THEN 'totalUsers' ELSE NULL END;
    IF v_metric IS NULL THEN RAISE EXCEPTION 'GA4 metric denied' USING ERRCODE='AV003'; END IF;
    v_obs:=pipeline.monitoring_google_observation_v1(p_tenant,p_context,
        'google.analytics_data.report.query','google.analytics_data.report.observation',v_resource,v_source);
    v_days:=pipeline.monitoring_report_days_v1(v_obs,v_source,p_row);
    v_zone:=v_obs->>'time_zone';
    v_coverage:=jsonb_build_object('time_zone',v_obs->'time_zone',
        'sampled',v_obs->'sampled','subject_to_thresholding',v_obs->'subject_to_thresholding',
        'data_loss_from_other_row',v_obs->'data_loss_from_other_row');
    v_expected_segment:='ga4:total:'||v_zone||':days='||v_days::text
        ||':sampled='||coalesce(v_obs->>'sampled','unknown')
        ||':thresholded='||coalesce(v_obs->>'subject_to_thresholding','unknown')
        ||':other='||coalesce(v_obs->>'data_loss_from_other_row','unknown');
    IF v_obs#>'{request,property_id}' IS DISTINCT FROM v_resource
       OR v_obs#>'{request,dimensions}' IS DISTINCT FROM '[]'::jsonb
       OR v_obs->'dimension_headers' IS DISTINCT FROM '[]'::jsonb
       OR v_obs#>'{request,offset}' IS DISTINCT FROM '0'::jsonb
       OR v_obs->'row_count' IS DISTINCT FROM '1'::jsonb
       OR jsonb_typeof(v_obs->'rows') IS DISTINCT FROM 'array'
       OR jsonb_typeof(v_obs->'metric_headers') IS DISTINCT FROM 'array'
       OR jsonb_typeof(v_obs#>'{request,metrics}') IS DISTINCT FROM 'array'
       OR jsonb_typeof(v_obs->'time_zone') IS DISTINCT FROM 'string'
       OR coalesce(v_zone,'') !~ '^[A-Za-z0-9/_+-]{1,128}$'
       OR NOT EXISTS(SELECT 1 FROM pg_timezone_names WHERE name=v_zone)
       OR coalesce(jsonb_typeof(v_obs->'sampled'),'null') NOT IN ('boolean','null')
       OR coalesce(jsonb_typeof(v_obs->'subject_to_thresholding'),'null') NOT IN ('boolean','null')
       OR coalesce(jsonb_typeof(v_obs->'data_loss_from_other_row'),'null') NOT IN ('boolean','null')
       OR v_source->'coverage' IS DISTINCT FROM v_coverage
       OR p_segment IS DISTINCT FROM v_expected_segment
    THEN RAISE EXCEPTION 'GA4 aggregate scope or coverage differs' USING ERRCODE='AV003'; END IF;
    IF jsonb_array_length(v_obs->'rows')<>1
       OR v_obs#>'{rows,0,dimensions}' IS DISTINCT FROM '[]'::jsonb
       OR jsonb_typeof(v_obs#>'{rows,0,metrics}') IS DISTINCT FROM 'array'
       OR (SELECT jsonb_agg(h->'name' ORDER BY ord)
           FROM jsonb_array_elements(v_obs->'metric_headers') WITH ORDINALITY AS x(h,ord))
            IS DISTINCT FROM v_obs#>'{request,metrics}'
       OR (SELECT count(*) FROM jsonb_array_elements(v_obs->'metric_headers') h
           WHERE h->>'name'=v_metric)<>1
    THEN RAISE EXCEPTION 'GA4 aggregate rows or headers differ' USING ERRCODE='AV003'; END IF;
    IF jsonb_array_length(v_obs#>'{rows,0,metrics}')<>jsonb_array_length(v_obs->'metric_headers')
    THEN RAISE EXCEPTION 'GA4 aggregate cell count differs' USING ERRCODE='AV003'; END IF;
    SELECT h,ord-1 INTO v_header,v_index
      FROM jsonb_array_elements(v_obs->'metric_headers') WITH ORDINALITY AS x(h,ord)
      WHERE h->>'name'=v_metric;
    v_value:=v_obs#>>ARRAY['rows','0','metrics',v_index::text];
    IF v_header->>'metric_type' IS DISTINCT FROM 'TYPE_INTEGER'
       OR jsonb_typeof(v_obs#>ARRAY['rows','0','metrics',v_index::text]) IS DISTINCT FROM 'string'
       OR coalesce(v_value,'') !~ '^(0|[1-9][0-9]{0,15})$'
    THEN RAISE EXCEPTION 'GA4 reported integer metric unavailable' USING ERRCODE='AV003'; END IF;
    IF v_value::numeric>9007199254740991
       OR v_value::numeric IS DISTINCT FROM (p_row#>>'{sample,value}')::numeric
    THEN RAISE EXCEPTION 'GA4 reported value differs' USING ERRCODE='AV003'; END IF;
    RETURN 'confirmed_google_analytics';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.monitoring_analytics_basis_v1(TEXT,TEXT,TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;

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
