-- Google shares the existing exact Start, approval and governance checks.
-- No roles, grants, credentials or provider requests are installed here.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.require_exact_observation_start_v1(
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
    IF p_family IS NULL OR p_family NOT IN ('publishing','google')
       OR (v_owner='google') IS DISTINCT FROM (p_family='google')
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

-- Retain the existing Publishing entrypoint, privileges and owner separation.
CREATE OR REPLACE FUNCTION pipeline.require_publishing_start_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_operation TEXT,p_sources JSONB)
RETURNS JSONB LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
    SELECT pipeline.require_exact_observation_start_v1(
        p_run,p_parent_run,p_parent,p_operation,p_sources,'publishing');
$$;
REVOKE ALL ON FUNCTION pipeline.require_publishing_start_v1(UUID,TEXT,BYTEA,TEXT,JSONB) FROM PUBLIC;

-- A DBA grants a specific resource and operation to an isolated owner login.
-- No credential value is stored here. Resource is the exact typed request
-- property/URL/target; submission permission is never implied by a read.
CREATE TABLE pipeline.google_owner_policies_v1 (
    policy_id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    role_name NAME NOT NULL,
    tenant_id TEXT NOT NULL CHECK(octet_length(tenant_id) BETWEEN 1 AND 256),
    operation_id TEXT NOT NULL CHECK(operation_id IN ('google.search_console.performance.query',
      'google.search_console.url_inspection.inspect',
      'google.search_console.sitemaps.list',
      'google.search_console.sitemap.submit',
      'google.analytics_data.report.query',
      'google.pagespeed.audit',
      'google.crux.metrics.query')),
    resource JSONB NOT NULL CHECK(jsonb_typeof(resource) IN ('object','string')
        AND octet_length(resource::text) BETWEEN 2 AND 8192),
    resource_sha256 TEXT GENERATED ALWAYS AS
        (encode(public.digest(resource::text,'sha256'),'hex')) STORED,
    max_response_bytes INTEGER NOT NULL CHECK(max_response_bytes BETWEEN 1 AND 4194304),
    timeout_seconds INTEGER NOT NULL CHECK(timeout_seconds BETWEEN 1 AND 180),
    expires_at TIMESTAMPTZ NOT NULL,
    UNIQUE(role_name,tenant_id,operation_id,resource_sha256)
);
ALTER TABLE pipeline.google_owner_policies_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.google_owner_policies_v1 FROM PUBLIC;

CREATE TABLE pipeline.google_owner_attempts_v1 (
    run_id UUID PRIMARY KEY REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    parent_run TEXT NOT NULL,
    child_run TEXT NOT NULL,
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    authority JSONB NOT NULL CHECK(jsonb_typeof(authority)='object'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    send_nonce UUID NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    started_by NAME NOT NULL DEFAULT session_user,
    started_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE pipeline.google_owner_results_v1 (
    run_id UUID PRIMARY KEY REFERENCES pipeline.google_owner_attempts_v1(run_id),
    result_bytes BYTEA NOT NULL CHECK(octet_length(result_bytes) BETWEEN 1 AND 524288),
    result_sha256 TEXT GENERATED ALWAYS AS
        (encode(public.digest(result_bytes,'sha256'),'hex')) STORED,
    confirmed_by NAME NOT NULL DEFAULT session_user,
    confirmed_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
ALTER TABLE pipeline.google_owner_attempts_v1 ENABLE ROW LEVEL SECURITY;
ALTER TABLE pipeline.google_owner_results_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.google_owner_attempts_v1,pipeline.google_owner_results_v1 FROM PUBLIC;

CREATE FUNCTION pipeline.guard_google_owner_evidence_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'Google owner evidence is immutable' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_google_owner_evidence_v1() FROM PUBLIC;
CREATE TRIGGER google_owner_attempt_immutable BEFORE UPDATE OR DELETE
    ON pipeline.google_owner_attempts_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_google_owner_evidence_v1();
CREATE TRIGGER google_owner_attempt_no_truncate BEFORE TRUNCATE
    ON pipeline.google_owner_attempts_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_google_owner_evidence_v1();
CREATE TRIGGER google_owner_result_immutable BEFORE UPDATE OR DELETE
    ON pipeline.google_owner_results_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_google_owner_evidence_v1();
CREATE TRIGGER google_owner_result_no_truncate BEFORE TRUNCATE
    ON pipeline.google_owner_results_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_google_owner_evidence_v1();

CREATE FUNCTION pipeline.read_google_owner_authority_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_operation TEXT,p_input BYTEA)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_authority JSONB;v_source JSONB;v_request JSONB;v_resource JSONB;
    v_policy pipeline.google_owner_policies_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Google input bytes denied' USING ERRCODE='AV001'; END IF;
    -- The source bytes checked against actual parent History must be the same
    -- bytes from which the independent resource policy is derived.
    SELECT jsonb_agg(get_byte(p_input,idx) ORDER BY idx) INTO v_source
        FROM generate_series(0,octet_length(p_input)-1) AS bytes(idx);
    v_authority:=pipeline.require_exact_observation_start_v1(
        p_run,p_parent_run,p_parent,p_operation,jsonb_build_object('input',v_source),'google');
    v_request:=convert_from(p_input,'UTF8')::jsonb;
    CASE p_operation
      WHEN 'google.analytics_data.report.query' THEN v_resource:=v_request->'property_id';
      WHEN 'google.pagespeed.audit' THEN v_resource:=v_request->'url';
      WHEN 'google.crux.metrics.query' THEN v_resource:=v_request->'target';
      ELSE v_resource:=v_request->'property';
    END CASE;
    SELECT * INTO v_policy FROM pipeline.google_owner_policies_v1 p
      WHERE p.role_name=session_user AND p.tenant_id=v_authority->>'tenant_id'
        AND p.operation_id=p_operation AND p.resource=v_resource
        AND p.expires_at>clock_timestamp()+make_interval(secs=>p.timeout_seconds)
      FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Google resource policy denied' USING ERRCODE='AV001'; END IF;
    RETURN v_authority||jsonb_build_object(
        'policy_id',v_policy.policy_id,'resource',v_resource,
        'max_response_bytes',v_policy.max_response_bytes,'timeout_seconds',v_policy.timeout_seconds);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_google_owner_authority_v1(UUID,TEXT,BYTEA,TEXT,BYTEA) FROM PUBLIC;

CREATE FUNCTION pipeline.begin_google_owner_v1(
    p_run UUID,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT,p_parent BYTEA,
    p_operation TEXT,p_input BYTEA,p_authority JSONB)
RETURNS TABLE(send_permit UUID,result_bytes BYTEA,result_sha256 TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_authority JSONB;v_attempt pipeline.google_owner_attempts_v1%ROWTYPE;v_input_sha TEXT;
BEGIN
    IF p_child_run IS NULL OR octet_length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Google execution identity denied' USING ERRCODE='AV001'; END IF;
    v_authority:=pipeline.read_google_owner_authority_v1(
        p_run,p_parent_run,p_parent,p_operation,p_input);
    IF p_authority IS DISTINCT FROM v_authority
    THEN RAISE EXCEPTION 'Google authority changed' USING ERRCODE='AV001'; END IF;
    v_input_sha:=encode(public.digest(p_input,'sha256'),'hex');
    -- Shared exact Start verification has acquired the canonical run locks.
    SELECT * INTO v_attempt FROM pipeline.google_owner_attempts_v1 a WHERE a.run_id=p_run;
    IF FOUND THEN
        IF v_attempt.parent_run IS DISTINCT FROM p_parent_run
           OR v_attempt.child_run IS DISTINCT FROM p_child_run
           OR v_attempt.dispatch_key IS DISTINCT FROM p_dispatch
           OR v_attempt.authority IS DISTINCT FROM v_authority
           OR v_attempt.input_sha256 IS DISTINCT FROM v_input_sha
           OR v_attempt.started_by<>session_user
        THEN RAISE EXCEPTION 'Google attempt identity differs' USING ERRCODE='AV001'; END IF;
        -- A prior attempt is uncertain unless immutable result exists. No
        -- second permit is returned, even after a crash or expired Activity.
        RETURN QUERY SELECT NULL::uuid,r.result_bytes,r.result_sha256
            FROM pipeline.google_owner_attempts_v1 a
            LEFT JOIN pipeline.google_owner_results_v1 r ON r.run_id=a.run_id
            WHERE a.run_id=p_run;
        RETURN;
    END IF;
    INSERT INTO pipeline.google_owner_attempts_v1(run_id,parent_run,child_run,dispatch_key,authority,input_sha256)
        VALUES(p_run,p_parent_run,p_child_run,p_dispatch,v_authority,v_input_sha)
        RETURNING * INTO v_attempt;
    RETURN QUERY SELECT v_attempt.send_nonce,NULL::bytea,NULL::text;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.begin_google_owner_v1(UUID,TEXT,TEXT,TEXT,BYTEA,TEXT,BYTEA,JSONB) FROM PUBLIC;

CREATE FUNCTION pipeline.confirm_google_owner_v1(
    p_run UUID,p_dispatch TEXT,p_nonce UUID,p_result BYTEA)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_attempt pipeline.google_owner_attempts_v1%ROWTYPE;v_result JSONB;v_sha TEXT;v_old BYTEA;
BEGIN
    IF NOT pipeline.one_step_is_separate_login_v1() OR p_nonce IS NULL
       OR p_result IS NULL OR octet_length(p_result) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Google completion denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    SELECT * INTO v_attempt FROM pipeline.google_owner_attempts_v1 a WHERE a.run_id=p_run;
    IF NOT FOUND OR v_attempt.started_by<>session_user OR v_attempt.send_nonce IS DISTINCT FROM p_nonce
       OR v_attempt.dispatch_key IS DISTINCT FROM p_dispatch
       OR v_attempt.authority->>'tenant_id' IS DISTINCT FROM pipeline.current_session_tenant_v1()
    THEN RAISE EXCEPTION 'Google completion identity denied' USING ERRCODE='AV001'; END IF;
    v_result:=convert_from(p_result,'UTF8')::jsonb;
    IF v_result->>'dispatch_execution_key' IS DISTINCT FROM p_dispatch
       OR jsonb_typeof(v_result->'outputs') IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_result->'outputs'))<>1
       OR NOT (v_result->'outputs' ? 'output')
       OR jsonb_typeof(v_result->'receipt_bytes') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_result->'receipt_bytes')=0
    THEN RAISE EXCEPTION 'Google completion shape denied' USING ERRCODE='AV001'; END IF;
    SELECT r.result_bytes,r.result_sha256 INTO v_old,v_sha
      FROM pipeline.google_owner_results_v1 r WHERE r.run_id=p_run;
    IF FOUND THEN
        IF v_old IS DISTINCT FROM p_result
        THEN RAISE EXCEPTION 'Google completion replay differs' USING ERRCODE='AV001'; END IF;
        RETURN v_sha;
    END IF;
    INSERT INTO pipeline.google_owner_results_v1(run_id,result_bytes)
        VALUES(p_run,p_result) RETURNING result_sha256 INTO v_sha;
    RETURN v_sha;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.confirm_google_owner_v1(UUID,TEXT,UUID,BYTEA) FROM PUBLIC;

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
