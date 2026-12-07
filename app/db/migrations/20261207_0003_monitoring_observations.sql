-- Independent typed monitoring operations, using the existing Start authority.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE OR REPLACE FUNCTION pipeline.require_exact_observation_start_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_operation TEXT,p_sources JSONB,p_family TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    g RECORD;a RECORD;h RECORD;b RECORD;
    v_request UUID;v_parent JSONB;v_node JSONB;v_instance TEXT;
    v_expected JSONB;v_inputs JSONB:='{}'::jsonb;v_port_schemas JSONB;
    v_port TEXT;v_schema TEXT;v_artifact TEXT;v_source JSONB;
    v_parent_sha TEXT;v_size BIGINT:=0;v_owner TEXT;v_effect TEXT;
    v_provider_requests INTEGER:=0;
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.one_step_is_separate_login_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_run IS NULL OR p_parent_run IS NULL
       OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_sources IS NULL OR jsonb_typeof(p_sources)<>'object'
       OR octet_length(p_sources::text)>8388608
       OR EXISTS (
           SELECT 1 FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace
           WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
             AND t.relkind IN ('r','p','v','m','f')
             AND (has_any_column_privilege(session_user,t.oid,'INSERT')
               OR has_any_column_privilege(session_user,t.oid,'UPDATE')
               OR has_table_privilege(session_user,t.oid,'DELETE')
               OR has_table_privilege(session_user,t.oid,'TRUNCATE')))
    THEN RAISE EXCEPTION 'Observation owner identity denied' USING ERRCODE='AV001'; END IF;
    CASE p_operation
      WHEN 'monitoring.observations.persist' THEN
        v_owner:='postgres_store';v_effect:='postgres.monitoring.persist';
        v_port_schemas:='{"input":"monitoring.observations.persist_request"}';
      WHEN 'monitoring.observations.query' THEN
        v_owner:='postgres_store';v_effect:='postgres.monitoring.query';
        v_port_schemas:='{"input":"monitoring.observations.query_request"}';
      WHEN 'google.search_console.performance.query' THEN
        v_owner:='google';v_effect:='google.search_console.performance.read';
        v_port_schemas:='{"input":"google.search_console.performance.request"}';
      WHEN 'google.search_console.url_inspection.inspect' THEN
        v_owner:='google';v_effect:='google.search_console.url_inspection.read';
        v_port_schemas:='{"input":"google.search_console.url_inspection.request"}';
      WHEN 'google.search_console.sitemaps.list' THEN
        v_owner:='google';v_effect:='google.search_console.sitemaps.read';
        v_port_schemas:='{"input":"google.search_console.sitemaps.request"}';
      WHEN 'google.search_console.sitemap.submit' THEN
        v_owner:='google';v_effect:='google.search_console.sitemap.submit';
        v_port_schemas:='{"input":"google.search_console.sitemap.submit_request"}';
      WHEN 'google.analytics_data.report.query' THEN
        v_owner:='google';v_effect:='google.analytics_data.report.read';
        v_port_schemas:='{"input":"google.analytics_data.report.request"}';
      WHEN 'google.pagespeed.audit' THEN
        v_owner:='google';v_effect:='google.pagespeed.audit';
        v_port_schemas:='{"input":"google.pagespeed.request"}';
      WHEN 'google.crux.metrics.query' THEN
        v_owner:='google';v_effect:='google.crux.metrics.read';
        v_port_schemas:='{"input":"google.crux.metrics.request"}';
      WHEN 'quality.browser.observe' THEN
        v_owner:='publication_runtime';v_effect:='publication.browser.observe';
        v_port_schemas:='{"input":"quality.browser.observe_request"}';
      WHEN 'media.asset.inspect' THEN
        v_owner:='publication_runtime';v_effect:='publication.media.inspect';
        v_port_schemas:='{"input":"media.asset.inspect_request"}';
      WHEN 'media.asset.materialize' THEN
        v_owner:='publication_runtime';v_effect:='publication.media.materialize';
        v_port_schemas:='{"input":"media.asset.materialize_request"}';
      WHEN 'publishing.render_candidate' THEN
        v_owner:='publication_runtime';v_effect:='publication.render';
        v_port_schemas:='{"approved":"cms.approved_revision"}';
      WHEN 'publishing.artifact.materialize' THEN
        v_owner:='publication_runtime';v_effect:='publication.materialize';
        v_port_schemas:='{"candidate":"publishing.rendered_candidate"}';
      WHEN 'publishing.release.check' THEN
        v_owner:='postgres_store';v_effect:='postgres.publication.admission';
        v_port_schemas:='{"approved":"cms.approved_revision","artifact":"publishing.release_artifact","preview":"publishing.preview_assessment"}';
      WHEN 'publishing.release.deliver' THEN
        v_owner:='publication_runtime';v_effect:='publication.deliver';
        v_port_schemas:='{"admission":"publishing.release_admission","artifact":"publishing.release_artifact"}';
      WHEN 'publishing.release.verify' THEN
        v_owner:='publication_runtime';v_effect:='publication.readback';
        v_port_schemas:='{"delivery":"publishing.delivery_receipt","artifact":"publishing.release_artifact"}';
      WHEN 'publishing.release.rollback' THEN
        v_owner:='publication_runtime';v_effect:='publication.rollback';
        v_port_schemas:='{"delivery":"publishing.delivery_receipt","previous":"publishing.release_verification"}';
      ELSE RAISE EXCEPTION 'Observation operation denied' USING ERRCODE='AV001';
    END CASE;
    IF p_family IS NULL OR p_family NOT IN ('publishing','google','monitoring')
       OR (v_owner='google') IS DISTINCT FROM (p_family='google')
       OR (p_operation IN ('monitoring.observations.persist','monitoring.observations.query')) IS DISTINCT FROM (p_family='monitoring')
    THEN RAISE EXCEPTION 'Owner family denied' USING ERRCODE='AV001'; END IF;
    IF p_family='google' THEN v_provider_requests:=1; END IF;
    IF (SELECT count(*) FROM jsonb_object_keys(p_sources))<>(SELECT count(*) FROM jsonb_object_keys(v_port_schemas))
    THEN RAISE EXCEPTION 'Observation exact port count denied' USING ERRCODE='AV001'; END IF;
    FOR v_port,v_schema IN SELECT * FROM jsonb_each_text(v_port_schemas) LOOP
        v_source:=p_sources->v_port;
        IF v_source IS NULL OR jsonb_typeof(v_source)<>'array'
        THEN RAISE EXCEPTION 'Observation source bytes missing' USING ERRCODE='AV001'; END IF;
        IF jsonb_array_length(v_source) NOT BETWEEN 1 AND 524288
        THEN RAISE EXCEPTION 'Observation source byte budget denied' USING ERRCODE='AV001'; END IF;
        v_size:=v_size+jsonb_array_length(v_source);
    END LOOP;
    IF v_size>524288 THEN RAISE EXCEPTION 'Observation total source budget denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_parent_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT gr.request_id INTO v_request FROM pipeline.operation_dag_one_step_request_grants_v1 gr
        WHERE gr.run_id=p_run AND gr.tenant_id=v_tenant;
    IF NOT FOUND THEN RAISE EXCEPTION 'Observation Start grant pending' USING ERRCODE='P0002'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('one-step-request|'||v_request::text,0));
    SELECT * INTO g FROM pipeline.operation_dag_one_step_request_grants_v1 gr
        WHERE gr.request_id=v_request FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Observation Start grant missing' USING ERRCODE='AV001'; END IF;
    IF g.state IN ('reserved','start_outcome_unknown') AND g.revoked_at IS NULL
       AND g.expires_at>clock_timestamp()
    THEN RAISE EXCEPTION 'Observation Start confirmation pending' USING ERRCODE='P0002'; END IF;
    SELECT * INTO h FROM pipeline.operation_dag_run_governance_v2
        WHERE parent_workflow_run_id=p_parent_run AND canonical_run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'Observation governance pending' USING ERRCODE='P0002'; END IF;
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run;
    IF NOT FOUND OR g.state IS DISTINCT FROM 'start_confirmed'
       OR g.run_id IS DISTINCT FROM p_run OR g.tenant_id IS DISTINCT FROM v_tenant
       OR g.operation_revision<>1 OR g.operation_id IS DISTINCT FROM p_operation
       OR g.issued_by=session_user OR g.reserved_by=session_user
       OR h.issued_by=session_user OR b.issued_by=session_user OR h.issued_by=b.issued_by
       OR g.context_key IS DISTINCT FROM h.context_key
       OR g.parent_workflow_id IS DISTINCT FROM h.parent_workflow_id
       OR g.plan_hash IS DISTINCT FROM h.plan_hash
       OR (g.limits->>'max_effect_dispatches')::numeric<>1
       OR (g.limits->>'max_provider_requests')::numeric IS DISTINCT FROM v_provider_requests
       OR (g.limits->>'max_charge_minor_units')::numeric IS DISTINCT FROM 0
       OR v_size>(g.limits->>'max_admitted_source_bytes')::numeric
    THEN RAISE EXCEPTION 'Observation Start denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO a FROM pipeline.operation_dag_one_step_request_approvals_v1 ap
        WHERE ap.authorization_event_id=g.authorization_event_id FOR SHARE;
    IF NOT FOUND OR a.approved_by IN (session_user,g.issued_by,g.reserved_by)
       OR a.request_id IS DISTINCT FROM g.request_id OR a.run_id IS DISTINCT FROM p_run
       OR a.tenant_id IS DISTINCT FROM v_tenant OR a.context_key IS DISTINCT FROM g.context_key
       OR a.principal_id IS DISTINCT FROM g.principal_id OR a.policy_id IS DISTINCT FROM g.policy_id
       OR a.operation_id IS DISTINCT FROM g.operation_id OR a.operation_revision IS DISTINCT FROM 1
       OR a.parent_workflow_id IS DISTINCT FROM g.parent_workflow_id
       OR a.plan_hash IS DISTINCT FROM g.plan_hash OR a.expected_start IS DISTINCT FROM g.expected_start
       OR a.limits IS DISTINCT FROM g.limits
       OR NOT EXISTS (SELECT 1 FROM pipeline.operation_dag_one_step_principal_policies_v1 pol
           WHERE pol.role_name=a.approved_by AND pol.tenant_id=v_tenant
             AND pol.context_key=g.context_key AND pol.principal_id=g.principal_id
             AND pol.policy_id=g.policy_id)
    THEN RAISE EXCEPTION 'Observation principal approval denied' USING ERRCODE='AV001'; END IF;


    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR v_parent #> '{plan,allowed_effects}' IS DISTINCT FROM jsonb_build_array(v_effect)
       OR jsonb_array_length(v_parent #> '{plan,nodes}') IS DISTINCT FROM 1
    THEN RAISE EXCEPTION 'Observation exact parent denied' USING ERRCODE='AV001'; END IF;
    v_node:=v_parent #> '{plan,nodes,0}';v_instance:=v_node->>'instance';
    v_expected:=g.expected_start->'source_payload_hashes';
    IF v_instance IS NULL OR octet_length(v_instance) NOT BETWEEN 1 AND 128
       OR v_node->'operation' IS DISTINCT FROM jsonb_build_object('id',p_operation,'revision',1)
       OR v_node->'permitted_effects' IS DISTINCT FROM jsonb_build_array(v_effect)
       OR v_parent->'owner_commands'->v_instance->>'owner' IS DISTINCT FROM v_owner
       OR v_parent->'owner_commands'->v_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->v_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR (SELECT count(*) FROM jsonb_object_keys(v_parent->'owner_commands'))<>1
       OR NOT (g.expected_start->'command_hashes' ? v_instance)
       OR (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))<>1
       OR (SELECT count(*) FROM jsonb_object_keys(v_expected))<>(SELECT count(*) FROM jsonb_object_keys(v_port_schemas))
       OR (SELECT count(*) FROM jsonb_object_keys(v_parent->'admitted'))<>(SELECT count(*) FROM jsonb_object_keys(v_port_schemas))
    THEN RAISE EXCEPTION 'Observation exact command denied' USING ERRCODE='AV001'; END IF;
    FOR v_port,v_schema IN SELECT * FROM jsonb_each_text(v_port_schemas) LOOP
        v_artifact:=v_node->'inputs'->v_port->>'artifact';
        v_source:=p_sources->v_port;
        IF v_artifact IS NULL OR NOT (v_expected ? v_artifact)
           OR EXISTS(SELECT 1 FROM jsonb_each(v_inputs) previous
               WHERE previous.value->>'artifact'=v_artifact)
           OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM jsonb_build_object('id',v_schema,'revision',1)
           OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
           OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM v_source
        THEN RAISE EXCEPTION 'Observation exact source denied' USING ERRCODE='AV001'; END IF;
        v_inputs:=v_inputs||jsonb_build_object(v_port,jsonb_build_object('source','external','artifact',v_artifact));
    END LOOP;
    IF v_node->'inputs' IS DISTINCT FROM v_inputs
       OR NOT pipeline.operation_dag_governance_matches_v2(p_run,v_tenant,g.context_key,
          g.parent_workflow_id,p_parent_run,g.plan_hash,v_parent_sha,TRUE)
       OR g.revoked_at IS NOT NULL OR a.revoked_at IS NOT NULL
       OR g.expires_at<=clock_timestamp() OR a.expires_at<=clock_timestamp()
    THEN RAISE EXCEPTION 'Observation active exact authority denied' USING ERRCODE='AV001'; END IF;
    RETURN jsonb_build_object('tenant_id',v_tenant,'context_key',g.context_key,
        'run_id',p_run::text,'parent_run_id',p_parent_run,'operation_id',p_operation,
        'source_payload_hashes',v_expected,'command_hash',g.expected_start->'command_hashes'->>v_instance);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_exact_observation_start_v1(UUID,TEXT,BYTEA,TEXT,JSONB,TEXT) FROM PUBLIC;

CREATE TABLE monitoring.series_observations_v1 (
    tenant_id TEXT NOT NULL CHECK(octet_length(tenant_id) BETWEEN 1 AND 256),
    context_key TEXT NOT NULL CHECK(octet_length(context_key) BETWEEN 1 AND 512),
    subject TEXT NOT NULL CHECK(octet_length(subject) BETWEEN 1 AND 512),
    segment TEXT NOT NULL CHECK(octet_length(segment) BETWEEN 1 AND 512),
    metric TEXT NOT NULL CHECK(metric IN ('http_probe_availability','http_probe_latency_ms',
        'search_console_clicks','search_console_impressions','search_console_ctr_ratio',
        'search_console_position','analytics_sessions','analytics_users',
        'lighthouse_performance_ratio','lighthouse_accessibility_ratio','lighthouse_seo_ratio',
        'crux_lcp_ms','crux_inp_ms','crux_cls')),
    observed_at_utc_seconds BIGINT NOT NULL CHECK(observed_at_utc_seconds>0),
    measurement JSONB NOT NULL CHECK(jsonb_typeof(measurement)='object'),
    stored_at_utc_seconds BIGINT NOT NULL CHECK(stored_at_utc_seconds>0),
    first_dispatch_key TEXT NOT NULL CHECK(first_dispatch_key ~ '^[0-9a-f]{64}$'),
    PRIMARY KEY(tenant_id,context_key,subject,segment,metric,observed_at_utc_seconds)
);
CREATE TABLE monitoring.observation_write_receipts_v1 (
    run_id UUID PRIMARY KEY REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    receipt JSONB NOT NULL CHECK(jsonb_typeof(receipt)='object')
);
ALTER TABLE monitoring.series_observations_v1 ENABLE ROW LEVEL SECURITY;
ALTER TABLE monitoring.observation_write_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON monitoring.series_observations_v1,monitoring.observation_write_receipts_v1 FROM PUBLIC;

CREATE FUNCTION monitoring.guard_immutable_observation_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'Monitoring evidence is immutable' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION monitoring.guard_immutable_observation_v1() FROM PUBLIC;
CREATE TRIGGER series_immutable BEFORE UPDATE OR DELETE ON monitoring.series_observations_v1
    FOR EACH ROW EXECUTE FUNCTION monitoring.guard_immutable_observation_v1();
CREATE TRIGGER series_no_truncate BEFORE TRUNCATE ON monitoring.series_observations_v1
    FOR EACH STATEMENT EXECUTE FUNCTION monitoring.guard_immutable_observation_v1();
CREATE TRIGGER receipt_immutable BEFORE UPDATE OR DELETE ON monitoring.observation_write_receipts_v1
    FOR EACH ROW EXECUTE FUNCTION monitoring.guard_immutable_observation_v1();
CREATE TRIGGER receipt_no_truncate BEFORE TRUNCATE ON monitoring.observation_write_receipts_v1
    FOR EACH STATEMENT EXECUTE FUNCTION monitoring.guard_immutable_observation_v1();

CREATE FUNCTION pipeline.monitoring_request_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_operation TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_auth JSONB;v_request JSONB;v_source JSONB;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Monitoring input denied' USING ERRCODE='AV001'; END IF;
    SELECT jsonb_agg(get_byte(p_input,idx) ORDER BY idx) INTO v_source
        FROM generate_series(0,octet_length(p_input)-1) AS bytes(idx);
    v_auth:=pipeline.require_exact_observation_start_v1(
        p_run,p_parent_run,p_parent,p_operation,jsonb_build_object('input',v_source),'monitoring');
    v_request:=convert_from(p_input,'UTF8')::jsonb;
    IF v_request#>>'{scope,tenant_id}' IS DISTINCT FROM v_auth->>'tenant_id'
       OR v_request#>>'{scope,context_key}' IS DISTINCT FROM v_auth->>'context_key'
       OR jsonb_typeof(v_request->'identity') IS DISTINCT FROM 'object'
       OR coalesce(octet_length(v_request#>>'{identity,subject}'),0) NOT BETWEEN 1 AND 512
       OR coalesce(octet_length(v_request#>>'{identity,segment}'),0) NOT BETWEEN 1 AND 512
       OR coalesce(v_request#>>'{identity,metric}','') NOT IN ('http_probe_availability','http_probe_latency_ms',
           'search_console_clicks','search_console_impressions','search_console_ctr_ratio',
           'search_console_position','analytics_sessions','analytics_users',
           'lighthouse_performance_ratio','lighthouse_accessibility_ratio','lighthouse_seo_ratio',
           'crux_lcp_ms','crux_inp_ms','crux_cls')
    THEN RAISE EXCEPTION 'Monitoring scope/series denied' USING ERRCODE='AV001'; END IF;
    RETURN v_request;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.monitoring_request_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.persist_monitoring_observations_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_row JSONB;v_tenant TEXT;v_context TEXT;v_subject TEXT;v_segment TEXT;v_metric TEXT;
    v_time BIGINT;v_prev BIGINT:=0;v_value NUMERIC;v_sha TEXT;v_count INTEGER:=0;
    v_result JSONB:='[]'::jsonb;v_receipt JSONB;
    old_receipt monitoring.observation_write_receipts_v1%ROWTYPE;
    stored monitoring.series_observations_v1%ROWTYPE;
BEGIN
    v_req:=pipeline.monitoring_request_v1(p_run,p_parent_run,p_parent,p_input,'monitoring.observations.persist');
    IF p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR jsonb_typeof(v_req->'measurements') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'Monitoring write denied' USING ERRCODE='AV001'; END IF;
    IF jsonb_array_length(v_req->'measurements') NOT BETWEEN 1 AND 50
    THEN RAISE EXCEPTION 'Monitoring batch denied' USING ERRCODE='AV001'; END IF;
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO old_receipt FROM monitoring.observation_write_receipts_v1 WHERE run_id=p_run;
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
    INSERT INTO monitoring.observation_write_receipts_v1 VALUES(p_run,p_dispatch,v_sha,v_receipt);
    RETURN v_receipt;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.persist_monitoring_observations_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.query_monitoring_observations_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_limit INTEGER;v_start BIGINT;v_end BIGINT;v_after BIGINT;
    v_count INTEGER:=0;v_next BIGINT;v_last BIGINT;v_result JSONB:='[]'::jsonb;stored RECORD;
BEGIN
    v_req:=pipeline.monitoring_request_v1(p_run,p_parent_run,p_parent,p_input,'monitoring.observations.query');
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
REVOKE ALL ON FUNCTION pipeline.query_monitoring_observations_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(
    p_request_id UUID,p_run_id UUID,p_tenant_id TEXT,p_principal_id TEXT,
    p_policy_id TEXT,p_context_key TEXT,p_plan_hash TEXT,p_reservation_nonce UUID
) RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
DECLARE g RECORD; a RECORD; b RECORD; v_now TIMESTAMPTZ;
BEGIN
  IF current_setting('transaction_isolation') <> 'read committed'
     OR NOT pipeline.one_step_is_separate_login_v1()
     OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant_id
     OR p_request_id IS NULL OR p_run_id IS NULL
     OR p_reservation_nonce IS NULL
     OR p_reservation_nonce='00000000-0000-0000-0000-000000000000'::uuid
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_request_grants_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_request_grants_v1','UPDATE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_request_approvals_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_principal_policies_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_principal_policies_v1','UPDATE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_principal_policies_v1','DELETE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_start_principals_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_start_principals_v1','UPDATE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_start_principals_v1','DELETE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_run_governance_v2','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_external_source_attestations_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_business_runs_v1','INSERT') THEN
     RETURN FALSE;
  END IF;
  PERFORM pg_advisory_xact_lock(hashtextextended(
      'operation-dag-business|' || p_run_id::text,0));
  PERFORM pg_advisory_xact_lock(hashtextextended(
      'one-step-request|' || p_request_id::text,0));
  v_now := clock_timestamp();
  SELECT * INTO g FROM pipeline.operation_dag_one_step_request_grants_v1
   WHERE request_id=p_request_id FOR UPDATE;
  IF NOT FOUND OR g.run_id IS DISTINCT FROM p_run_id
     OR g.tenant_id IS DISTINCT FROM p_tenant_id
     OR g.principal_id IS DISTINCT FROM p_principal_id
     OR g.policy_id IS DISTINCT FROM p_policy_id
     OR g.context_key IS DISTINCT FROM p_context_key
     OR g.plan_hash IS DISTINCT FROM p_plan_hash
     OR g.parent_workflow_id IS DISTINCT FROM
          'alegria-operation-dag-v2-' || p_run_id::text
     OR g.state<>'unclaimed' OR g.revoked_at IS NOT NULL
     OR g.issued_at>v_now OR g.expires_at<=v_now + interval '90 seconds'
     OR g.issued_by=session_user THEN RETURN FALSE; END IF;
  SELECT * INTO a FROM pipeline.operation_dag_one_step_request_approvals_v1
   WHERE authorization_event_id=g.authorization_event_id;
  IF NOT FOUND OR a.request_id IS DISTINCT FROM p_request_id
     OR a.run_id IS DISTINCT FROM p_run_id OR a.tenant_id IS DISTINCT FROM p_tenant_id
     OR a.principal_id IS DISTINCT FROM p_principal_id
     OR a.policy_id IS DISTINCT FROM p_policy_id
     OR a.context_key IS DISTINCT FROM p_context_key
     OR a.plan_hash IS DISTINCT FROM p_plan_hash
     OR a.expected_start IS DISTINCT FROM g.expected_start
     OR a.limits IS DISTINCT FROM g.limits
     OR a.revoked_at IS NOT NULL OR a.expires_at<=v_now + interval '90 seconds'
     OR a.approved_by=session_user THEN RETURN FALSE; END IF;
  SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1
   WHERE run_id=p_run_id;
  IF NOT FOUND OR b.tenant_id IS DISTINCT FROM p_tenant_id
     OR b.context_key IS DISTINCT FROM p_context_key
     OR b.plan_hash IS DISTINCT FROM p_plan_hash
     OR b.parent_workflow_id IS DISTINCT FROM g.parent_workflow_id
     OR b.revoked_at IS NOT NULL OR b.expires_at<=v_now + interval '90 seconds'
     OR b.issued_by=session_user
     OR NOT EXISTS (SELECT 1 FROM pipeline.tenant_context_ownership o
              WHERE o.tenant_id=p_tenant_id AND o.context_key=p_context_key) THEN
     RETURN FALSE;
  END IF;
  -- The Start LOGIN's own independently provisioned identity + ceiling,
  -- not a principal copied from the client's locator or the grant itself.
  IF NOT EXISTS (
      SELECT 1 FROM pipeline.operation_dag_one_step_start_principals_v1 sp
       WHERE sp.role_name=session_user AND sp.context_key=p_context_key
         AND sp.tenant_id=p_tenant_id AND sp.principal_id=p_principal_id
         AND sp.policy_id=p_policy_id
         AND pipeline.one_step_limits_within_v1(g.limits,sp.max_limits)
  ) THEN RETURN FALSE; END IF;
  -- Site planning is a single local mutation with an exact approved DTO,
  -- not an assertion that the user-supplied change set is an observed HTML source.
  IF g.operation_id='planning.site_plan.commit' AND NOT (
      g.operation_revision=1
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'command_hashes'))=1
  ) THEN RETURN FALSE; END IF;
  -- These two scoped observations read existing PG state, not external
  -- provider evidence. The owner independently checks exact History/tenant.
  IF g.operation_id IN ('site.state.read','knowledge.evidence.query') AND NOT (
      g.operation_revision=1
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'command_hashes'))=1
  ) THEN RETURN FALSE; END IF;
  IF g.operation_id IN ('monitoring.availability.observe','monitoring.observations.persist',
      'monitoring.observations.query','monitoring.series.compare') AND NOT (
      g.operation_revision=1
      AND (g.limits->>'max_effect_dispatches')::numeric=
          (CASE WHEN g.operation_id='monitoring.series.compare' THEN 0 ELSE 1 END)
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))=1
  ) THEN RETURN FALSE; END IF;
  -- A paid vector search must have its own exact independent tariff grant.
  IF g.operation_id='knowledge.vector_candidates.search' AND NOT (
      g.operation_revision=1
      AND EXISTS (SELECT 1 FROM pipeline.knowledge_vector_admissions_v1 e
          WHERE e.grant_id=g.request_id AND e.run_id=g.run_id AND e.tenant_id=g.tenant_id
            AND e.issued_by<>session_user AND e.revoked_at IS NULL
            AND e.expires_at>v_now+interval '90 seconds'
            AND g.expected_start->'source_payload_hashes'->>e.artifact_id=e.source_hash
            AND g.expected_start->'command_hashes'->>e.instance_id=e.command_hash)
  ) THEN RETURN FALSE; END IF;
  -- A reviewer vote must never fall back to the generic source-attestation path.
  IF g.operation_id='truth.review.submit' AND NOT (
      g.operation_revision=1 AND g.policy_id='truth-reviewer-v1'
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=2
  ) THEN RETURN FALSE; END IF;
  -- Paid generation cannot use the raw-source exception instead of the
  -- dedicated independently issued evidence/quote record.
  IF g.operation_id='editorial.draft.generate' AND NOT (
      g.operation_revision=1 AND g.operation_id='editorial.draft.generate'
      AND EXISTS (SELECT 1 FROM pipeline.editorial_generation_admissions_v1 e
          WHERE e.grant_id=g.request_id AND e.run_id=g.run_id AND e.tenant_id=g.tenant_id
            AND e.issued_by<>session_user AND e.revoked_at IS NULL
            AND e.expires_at>v_now+interval '90 seconds'
            AND g.expected_start->'source_payload_hashes'->>e.artifact_id=e.source_hash
            AND g.expected_start->'command_hashes'->>e.instance_id=e.command_hash)
  ) THEN RETURN FALSE; END IF;
  -- Exact CMS DTOs are approved by the existing independent Start roles.
  -- A commit additionally requires the provisioned CMS reviewer identity.
  IF g.operation_id IN ('cms.review.request','cms.review.decision.check',
      'cms.review.decision.commit','cms.approved_revision.select') THEN
      IF NOT (
      g.operation_revision=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (g.limits->>'max_effect_dispatches')::numeric=
          CASE WHEN g.operation_id='cms.review.decision.check' THEN 0 ELSE 1 END
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=
          CASE WHEN g.operation_id='cms.review.decision.commit' THEN 1 ELSE 2 END
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'command_hashes'))=1
      AND (g.operation_id<>'cms.review.decision.commit' OR g.policy_id='cms-reviewer-v1')
  ) THEN RETURN FALSE; END IF;
  END IF;
  -- Publishing inputs are exact approved typed artifacts, not observed raw HTML.
  -- Apply the same independent principal approval and exact resource ceilings.
  IF g.operation_id IN ('quality.browser.observe','media.asset.inspect','media.asset.materialize',
      'publishing.render_candidate','publishing.artifact.materialize',
      'publishing.preview.validate','publishing.release.check','publishing.release.deliver',
      'publishing.release.verify','publishing.release.rollback','publishing.rebuild_impact.detect') THEN
    IF NOT (
      g.operation_revision=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (g.limits->>'max_effect_dispatches')::numeric=
          CASE WHEN g.operation_id IN ('publishing.preview.validate','publishing.rebuild_impact.detect') THEN 0 ELSE 1 END
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))=
          CASE WHEN g.operation_id='publishing.release.check' THEN 3
               WHEN g.operation_id IN ('publishing.release.deliver','publishing.release.verify',
                    'publishing.release.rollback','publishing.rebuild_impact.detect') THEN 2
               ELSE 1 END
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))=1
    ) THEN RETURN FALSE; END IF;
  END IF;
  -- Google consumes exactly one independently authorized provider request.
  -- These inputs are typed queries, not externally authenticated observations.
  IF g.operation_id IN ('google.search_console.performance.query',
      'google.search_console.url_inspection.inspect',
      'google.search_console.sitemaps.list',
      'google.search_console.sitemap.submit',
      'google.analytics_data.report.query',
      'google.pagespeed.audit',
      'google.crux.metrics.query') THEN
    IF NOT (g.operation_id IN ('google.search_console.performance.query',
      'google.search_console.url_inspection.inspect',
      'google.search_console.sitemaps.list',
      'google.search_console.sitemap.submit',
      'google.analytics_data.report.query',
      'google.pagespeed.audit',
      'google.crux.metrics.query')
      AND g.operation_revision=1
      AND (g.limits->>'max_provider_requests')::numeric=1
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))=1) THEN RETURN FALSE; END IF;
  END IF;
  -- DataForSEO is an approved exact typed query, not observed raw content.
  -- This branch changes only the search reservation and preserves all other
  -- predicates from the immediately preceding canonical reservation function.
  IF g.operation_id IN ('dataforseo.google_organic.search',
      'dataforseo.keyword_ideas.discover','dataforseo.keyword_metrics.query') THEN
      IF NOT (
          g.operation_revision=1
          AND g.limits->>'currency_code'='USD'
          AND (g.limits->>'max_effect_dispatches')::numeric=1
          AND (g.limits->>'max_provider_requests')::numeric=1
          AND (g.limits->>'max_charge_minor_units')::numeric>0
          AND (SELECT count(*) FROM jsonb_object_keys(
              g.expected_start->'command_hashes'))=1
          AND (SELECT count(*) FROM jsonb_object_keys(
              g.expected_start->'source_payload_hashes'))=1
          AND EXISTS (
              SELECT 1
              FROM jsonb_each_text(g.expected_start->'command_hashes') cmd
              CROSS JOIN jsonb_each_text(g.expected_start->'source_payload_hashes') query
              WHERE cmd.value=query.value
          )
      ) THEN RETURN FALSE; END IF;
  ELSE
  -- An approved zero-effect *pure calculation* may consume one exact-hash
  -- user-supplied DTO without claiming authenticated source provenance. Both
  -- independent SQL roles already bound the exact command, payload hash,
  -- operation, tenant, user and one-use budget. This exception is strictly
  -- enumerated: never admit a provider/effect, a future revision, a multi-
  -- source request or a nonzero budget through the pure-input path.
  -- Manual editorial input is an approved answer, not captured HTML.
  -- One exact approved input, one PG dispatch, no provider or charge.
  -- The effect owner still has to attest History and the stored task.
  IF NOT (
      g.operation_revision=1
      AND g.operation_id IN (
          'seo_steps.extract_procedural_rules',
          'seo_steps.normalize_serp_queries',
          'seo_steps.build_seo_opportunities',
          'truth.judge_completeness',
          'truth.detect_contradictions',
          'semantic.entity_spans'
      )
      AND (g.limits->>'max_effect_dispatches')::numeric=0
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
  ) AND NOT (
      g.operation_revision=1
      AND g.operation_id='editorial.draft.submit_manual'
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
  ) AND NOT (
      -- A human vote is an independently approved pair of exact DTOs,
      -- not an assertion that either DTO is an observed raw source.
      g.operation_revision=1
      AND g.operation_id='truth.review.submit'
      AND g.policy_id='truth-reviewer-v1'
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=2
  ) AND NOT (
      g.operation_revision=1 AND g.operation_id='editorial.draft.generate'
      AND EXISTS (SELECT 1 FROM pipeline.editorial_generation_admissions_v1 e
          WHERE e.grant_id=g.request_id AND e.run_id=g.run_id AND e.tenant_id=g.tenant_id
            AND e.issued_by<>session_user AND e.revoked_at IS NULL
            AND e.expires_at>v_now+interval '90 seconds'
            AND g.expected_start->'source_payload_hashes'->>e.artifact_id=e.source_hash
            AND g.expected_start->'command_hashes'->>e.instance_id=e.command_hash)
  ) AND NOT (
      g.operation_revision=1 AND g.operation_id='knowledge.vector_candidates.search'
      AND EXISTS (SELECT 1 FROM pipeline.knowledge_vector_admissions_v1 e
          WHERE e.grant_id=g.request_id AND e.run_id=g.run_id AND e.tenant_id=g.tenant_id
            AND e.issued_by<>session_user AND e.revoked_at IS NULL
            AND e.expires_at>v_now+interval '90 seconds'
            AND g.expected_start->'source_payload_hashes'->>e.artifact_id=e.source_hash
            AND g.expected_start->'command_hashes'->>e.instance_id=e.command_hash)
  ) AND NOT (
      g.operation_id='planning.site_plan.commit' AND g.operation_revision=1
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'command_hashes'))=1
  ) AND NOT (
      g.operation_id IN ('site.state.read','knowledge.evidence.query')
      AND (
      g.operation_revision=1
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'command_hashes'))=1
      )
  ) AND NOT (
      g.operation_id IN ('cms.review.request','cms.review.decision.check',
      'cms.review.decision.commit','cms.approved_revision.select')
      AND (
      g.operation_revision=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (g.limits->>'max_effect_dispatches')::numeric=
          CASE WHEN g.operation_id='cms.review.decision.check' THEN 0 ELSE 1 END
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=
          CASE WHEN g.operation_id='cms.review.decision.commit' THEN 1 ELSE 2 END
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'command_hashes'))=1
      AND (g.operation_id<>'cms.review.decision.commit' OR g.policy_id='cms-reviewer-v1')
  )
  ) AND NOT (
      g.operation_id IN ('quality.browser.observe','media.asset.inspect','media.asset.materialize',
      'publishing.render_candidate','publishing.artifact.materialize',
      'publishing.preview.validate','publishing.release.check','publishing.release.deliver',
      'publishing.release.verify','publishing.release.rollback','publishing.rebuild_impact.detect')
      AND (
      g.operation_revision=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (g.limits->>'max_effect_dispatches')::numeric=
          CASE WHEN g.operation_id IN ('publishing.preview.validate','publishing.rebuild_impact.detect') THEN 0 ELSE 1 END
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))=
          CASE WHEN g.operation_id='publishing.release.check' THEN 3
               WHEN g.operation_id IN ('publishing.release.deliver','publishing.release.verify',
                    'publishing.release.rollback','publishing.rebuild_impact.detect') THEN 2
               ELSE 1 END
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))=1
      )
  ) AND NOT (
      g.operation_id IN ('google.search_console.performance.query',
      'google.search_console.url_inspection.inspect',
      'google.search_console.sitemaps.list',
      'google.search_console.sitemap.submit',
      'google.analytics_data.report.query',
      'google.pagespeed.audit',
      'google.crux.metrics.query')
      AND g.operation_revision=1
      AND (g.limits->>'max_provider_requests')::numeric=1
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))=1
  ) AND NOT (
      g.operation_id IN ('monitoring.availability.observe','monitoring.observations.persist',
      'monitoring.observations.query','monitoring.series.compare')
      AND g.operation_revision=1
      AND (g.limits->>'max_effect_dispatches')::numeric=
          (CASE WHEN g.operation_id='monitoring.series.compare' THEN 0 ELSE 1 END)
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))=1
  ) AND EXISTS (SELECT 1 FROM jsonb_each_text(g.expected_start->'source_payload_hashes') src
       WHERE NOT EXISTS (
         SELECT 1 FROM pipeline.operation_dag_external_source_attestations_v1 att
          WHERE att.run_id=p_run_id AND att.tenant_id=p_tenant_id
            AND att.context_key=p_context_key AND att.plan_hash=p_plan_hash
            AND att.artifact_id=src.key AND att.payload_hash=src.value
            AND att.revoked_at IS NULL AND att.expires_at>v_now + interval '90 seconds'
       )) THEN RETURN FALSE; END IF;
  END IF;
  UPDATE pipeline.operation_dag_one_step_request_grants_v1
    SET state='reserved', reservation_nonce=p_reservation_nonce,
        reserved_by=session_user,reserved_at=v_now
    WHERE request_id=p_request_id AND state='unclaimed';
  RETURN FOUND;
END;
$$;

REVOKE ALL ON FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(
    UUID,UUID,TEXT,TEXT,TEXT,TEXT,TEXT,UUID) FROM PUBLIC;

COMMIT;
