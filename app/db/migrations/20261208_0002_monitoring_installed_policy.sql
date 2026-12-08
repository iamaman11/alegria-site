-- Monitoring uses the same installed Start policy and exact node binding.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE monitoring.observation_write_receipts_v1
    ADD COLUMN instance TEXT NOT NULL DEFAULT 'legacy'
        CHECK(octet_length(instance) BETWEEN 1 AND 128);
ALTER TABLE monitoring.observation_write_receipts_v1
    DROP CONSTRAINT observation_write_receipts_v1_pkey,
    ADD PRIMARY KEY(run_id,instance),
    ALTER COLUMN instance DROP DEFAULT;

CREATE FUNCTION pipeline.monitoring_request_v2(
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
           'crux_lcp_ms','crux_inp_ms','crux_cls')
    THEN RAISE EXCEPTION 'Monitoring scope/series denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,p_operation,
        'postgres_store',v_effect,v_schema);
    RETURN v_request;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.monitoring_request_v2(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.persist_monitoring_observations_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_row JSONB;v_tenant TEXT;v_context TEXT;v_subject TEXT;v_segment TEXT;v_metric TEXT;
    v_time BIGINT;v_prev BIGINT:=0;v_value NUMERIC;v_sha TEXT;v_count INTEGER:=0;
    v_result JSONB:='[]'::jsonb;v_receipt JSONB;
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
           OR (v_metric IN ('search_console_clicks','search_console_impressions','analytics_sessions','analytics_users') AND trunc(v_value)<>v_value)
        THEN RAISE EXCEPTION 'Monitoring sample invalid' USING ERRCODE='AV001'; END IF;
        v_prev:=v_time;
        INSERT INTO monitoring.series_observations_v1(tenant_id,context_key,subject,segment,metric,
            observed_at_utc_seconds,measurement,stored_at_utc_seconds,first_dispatch_key)
        VALUES(v_tenant,v_context,v_subject,v_segment,v_metric,v_time,v_row,
            floor(extract(epoch FROM clock_timestamp()))::bigint,p_dispatch)
        ON CONFLICT DO NOTHING;
        SELECT * INTO STRICT stored FROM monitoring.series_observations_v1
          WHERE tenant_id=v_tenant AND context_key=v_context AND subject=v_subject AND segment=v_segment
            AND metric=v_metric AND observed_at_utc_seconds=v_time;
        IF stored.measurement IS DISTINCT FROM v_row
        THEN RAISE EXCEPTION 'Monitoring conflicting measurement' USING ERRCODE='AV005'; END IF;
        IF stored.first_dispatch_key=p_dispatch THEN v_count:=v_count+1; END IF;
        v_result:=v_result||jsonb_build_array(jsonb_build_object('measurement',stored.measurement,
            'evidence_basis','caller_supplied','stored_at_utc_seconds',stored.stored_at_utc_seconds,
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

CREATE FUNCTION pipeline.query_monitoring_observations_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_limit INTEGER;v_start BIGINT;v_end BIGINT;v_after BIGINT;
    v_count INTEGER:=0;v_next BIGINT;v_last BIGINT;v_result JSONB:='[]'::jsonb;stored RECORD;
BEGIN
    v_req:=pipeline.monitoring_request_v2(p_run,p_parent_run,p_parent,p_input,'monitoring.observations.query',p_instance);
    v_limit:=(v_req#>>'{page,limit}')::integer;
    v_start:=(v_req->>'start_utc_seconds')::bigint;v_end:=(v_req->>'end_utc_seconds')::bigint;
    v_after:=(v_req#>>'{page,after_utc_seconds}')::bigint;
    IF p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR v_limit IS NULL OR v_limit NOT BETWEEN 1 AND 50
       OR v_start IS NULL OR v_end IS NULL OR v_start<=0 OR v_start>=v_end
       OR (v_after IS NOT NULL AND (v_after<v_start OR v_after>=v_end))
    THEN RAISE EXCEPTION 'Monitoring query denied' USING ERRCODE='AV001'; END IF;
    FOR stored IN SELECT * FROM monitoring.series_observations_v1 s
      WHERE s.tenant_id=v_req#>>'{scope,tenant_id}' AND s.context_key=v_req#>>'{scope,context_key}'
        AND s.subject=v_req#>>'{identity,subject}' AND s.segment=v_req#>>'{identity,segment}'
        AND s.metric=v_req#>>'{identity,metric}'
        AND s.observed_at_utc_seconds>=v_start AND s.observed_at_utc_seconds<v_end
        AND (v_after IS NULL OR s.observed_at_utc_seconds>v_after)
      ORDER BY s.observed_at_utc_seconds LIMIT v_limit+1
    LOOP
        IF v_count=v_limit THEN v_next:=v_last;EXIT; END IF;
        v_count:=v_count+1;v_last:=stored.observed_at_utc_seconds;
        v_result:=v_result||jsonb_build_array(jsonb_build_object('measurement',stored.measurement,
            'evidence_basis','caller_supplied','stored_at_utc_seconds',stored.stored_at_utc_seconds,
            'first_dispatch_key',stored.first_dispatch_key));
    END LOOP;
    RETURN jsonb_build_object('request',v_req,'observed_at_utc_seconds',
        floor(extract(epoch FROM clock_timestamp()))::bigint,'observations',v_result,'next_after_utc_seconds',v_next);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.query_monitoring_observations_v2(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT) FROM PUBLIC;

DROP FUNCTION pipeline.persist_monitoring_observations_v1(UUID,TEXT,BYTEA,BYTEA,TEXT);
DROP FUNCTION pipeline.query_monitoring_observations_v1(UUID,TEXT,BYTEA,BYTEA,TEXT);
DROP FUNCTION pipeline.monitoring_request_v1(UUID,TEXT,BYTEA,BYTEA,TEXT);
COMMIT;
