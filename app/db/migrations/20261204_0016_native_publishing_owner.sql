-- Publishing Start/History authority and durable owner result. Requires the canonical
-- business-governance migrations and private Publishing transaction core.
BEGIN;
SET LOCAL lock_timeout='5s';

-- Exact one-step Publishing admission, reusing existing authenticated
-- Start grant, approval and V2 governance. No grant, new principal policy,
-- deployment or raw mutation capability is installed by this migration.
-- The owner MUST independently attest reciprocal server History and compare
-- the returned BLAKE3 source/command hashes before any private effect.
CREATE FUNCTION pipeline.require_publishing_start_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_operation TEXT,p_sources JSONB)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    g RECORD;a RECORD;h RECORD;b RECORD;
    v_request UUID;v_parent JSONB;v_node JSONB;v_instance TEXT;
    v_expected JSONB;v_inputs JSONB:='{}'::jsonb;v_port_schemas JSONB;
    v_port TEXT;v_schema TEXT;v_artifact TEXT;v_source JSONB;
    v_parent_sha TEXT;v_size BIGINT:=0;v_owner TEXT;v_effect TEXT;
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
    THEN RAISE EXCEPTION 'Publishing owner identity denied' USING ERRCODE='AV001'; END IF;
    CASE p_operation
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
      ELSE RAISE EXCEPTION 'Publishing operation denied' USING ERRCODE='AV001';
    END CASE;
    IF (SELECT count(*) FROM jsonb_object_keys(p_sources))<>(SELECT count(*) FROM jsonb_object_keys(v_port_schemas))
    THEN RAISE EXCEPTION 'Publishing exact port count denied' USING ERRCODE='AV001'; END IF;
    FOR v_port,v_schema IN SELECT * FROM jsonb_each_text(v_port_schemas) LOOP
        v_source:=p_sources->v_port;
        IF v_source IS NULL OR jsonb_typeof(v_source)<>'array'
        THEN RAISE EXCEPTION 'Publishing source bytes missing' USING ERRCODE='AV001'; END IF;
        IF jsonb_array_length(v_source) NOT BETWEEN 1 AND 524288
        THEN RAISE EXCEPTION 'Publishing source byte budget denied' USING ERRCODE='AV001'; END IF;
        v_size:=v_size+jsonb_array_length(v_source);
    END LOOP;
    IF v_size>524288 THEN RAISE EXCEPTION 'Publishing total source budget denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_parent_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT gr.request_id INTO v_request FROM pipeline.operation_dag_one_step_request_grants_v1 gr
        WHERE gr.run_id=p_run AND gr.tenant_id=v_tenant;
    IF NOT FOUND THEN RAISE EXCEPTION 'Publishing Start grant pending' USING ERRCODE='P0002'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('one-step-request|'||v_request::text,0));
    SELECT * INTO g FROM pipeline.operation_dag_one_step_request_grants_v1 gr
        WHERE gr.request_id=v_request FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Publishing Start grant missing' USING ERRCODE='AV001'; END IF;
    IF g.state IN ('reserved','start_outcome_unknown') AND g.revoked_at IS NULL
       AND g.expires_at>clock_timestamp()
    THEN RAISE EXCEPTION 'Publishing Start confirmation pending' USING ERRCODE='P0002'; END IF;
    SELECT * INTO h FROM pipeline.operation_dag_run_governance_v2
        WHERE parent_workflow_run_id=p_parent_run AND canonical_run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'Publishing governance pending' USING ERRCODE='P0002'; END IF;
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
       OR (g.limits->>'max_provider_requests')::numeric<>0
       OR (g.limits->>'max_charge_minor_units')::numeric<>0
       OR v_size>(g.limits->>'max_admitted_source_bytes')::numeric
    THEN RAISE EXCEPTION 'Publishing Start denied' USING ERRCODE='AV001'; END IF;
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
    THEN RAISE EXCEPTION 'Publishing principal approval denied' USING ERRCODE='AV001'; END IF;


    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR v_parent #> '{plan,allowed_effects}' IS DISTINCT FROM jsonb_build_array(v_effect)
       OR jsonb_array_length(v_parent #> '{plan,nodes}') IS DISTINCT FROM 1
    THEN RAISE EXCEPTION 'Publishing exact parent denied' USING ERRCODE='AV001'; END IF;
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
    THEN RAISE EXCEPTION 'Publishing exact command denied' USING ERRCODE='AV001'; END IF;
    FOR v_port,v_schema IN SELECT * FROM jsonb_each_text(v_port_schemas) LOOP
        v_artifact:=v_node->'inputs'->v_port->>'artifact';
        v_source:=p_sources->v_port;
        IF v_artifact IS NULL OR NOT (v_expected ? v_artifact)
           OR EXISTS(SELECT 1 FROM jsonb_each(v_inputs) previous
               WHERE previous.value->>'artifact'=v_artifact)
           OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM jsonb_build_object('id',v_schema,'revision',1)
           OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
           OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM v_source
        THEN RAISE EXCEPTION 'Publishing exact source denied' USING ERRCODE='AV001'; END IF;
        v_inputs:=v_inputs||jsonb_build_object(v_port,jsonb_build_object('source','external','artifact',v_artifact));
    END LOOP;
    IF v_node->'inputs' IS DISTINCT FROM v_inputs
       OR NOT pipeline.operation_dag_governance_matches_v2(p_run,v_tenant,g.context_key,
          g.parent_workflow_id,p_parent_run,g.plan_hash,v_parent_sha,TRUE)
       OR g.revoked_at IS NOT NULL OR a.revoked_at IS NOT NULL
       OR g.expires_at<=clock_timestamp() OR a.expires_at<=clock_timestamp()
    THEN RAISE EXCEPTION 'Publishing active exact authority denied' USING ERRCODE='AV001'; END IF;
    RETURN jsonb_build_object('tenant_id',v_tenant,'context_key',g.context_key,
        'run_id',p_run::text,'parent_run_id',p_parent_run,'operation_id',p_operation,
        'source_payload_hashes',v_expected,'command_hash',g.expected_start->'command_hashes'->>v_instance);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_publishing_start_v1(UUID,TEXT,BYTEA,TEXT,JSONB) FROM PUBLIC;
-- One durable attempt per canonical Start. The restricted authorization
-- LOGIN cannot read/write raw CMS tables. The already trusted internal
-- publication executor is separate from this narrow admission capability.
CREATE TABLE pipeline.publishing_owner_attempts_v1 (
    run_id UUID PRIMARY KEY REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    parent_run TEXT NOT NULL,
    child_run TEXT NOT NULL,
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    authority JSONB NOT NULL CHECK(jsonb_typeof(authority)='object'),
    send_nonce UUID NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    started_by NAME NOT NULL DEFAULT session_user,
    started_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE pipeline.publishing_owner_results_v1 (
    run_id UUID PRIMARY KEY REFERENCES pipeline.publishing_owner_attempts_v1(run_id),
    result_bytes BYTEA NOT NULL CHECK(octet_length(result_bytes) BETWEEN 1 AND 524288),
    result_sha256 TEXT GENERATED ALWAYS AS (encode(public.digest(result_bytes,'sha256'),'hex')) STORED,
    confirmed_by NAME NOT NULL DEFAULT session_user,
    confirmed_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
ALTER TABLE pipeline.publishing_owner_attempts_v1 ENABLE ROW LEVEL SECURITY;
ALTER TABLE pipeline.publishing_owner_results_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.publishing_owner_attempts_v1,pipeline.publishing_owner_results_v1 FROM PUBLIC;
CREATE TRIGGER publishing_owner_attempt_immutable BEFORE UPDATE OR DELETE
    ON pipeline.publishing_owner_attempts_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE TRIGGER publishing_owner_attempt_no_truncate BEFORE TRUNCATE
    ON pipeline.publishing_owner_attempts_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE TRIGGER publishing_owner_result_immutable BEFORE UPDATE OR DELETE
    ON pipeline.publishing_owner_results_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();
CREATE TRIGGER publishing_owner_result_no_truncate BEFORE TRUNCATE
    ON pipeline.publishing_owner_results_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_publishing_admission_v1();

CREATE FUNCTION pipeline.begin_publishing_owner_v1(
    p_run UUID,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT,p_parent BYTEA,p_operation TEXT,p_sources JSONB)
RETURNS TABLE(authority JSONB,send_permit UUID,result_bytes BYTEA,result_sha256 TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_authority JSONB;v_attempt pipeline.publishing_owner_attempts_v1%ROWTYPE;
BEGIN
    IF p_child_run IS NULL OR octet_length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Publishing execution identity denied' USING ERRCODE='AV001'; END IF;
    v_authority:=pipeline.require_publishing_start_v1(p_run,p_parent_run,p_parent,p_operation,p_sources);
    SELECT * INTO v_attempt FROM pipeline.publishing_owner_attempts_v1 a WHERE a.run_id=p_run;
    IF FOUND THEN
        IF v_attempt.parent_run IS DISTINCT FROM p_parent_run
           OR v_attempt.child_run IS DISTINCT FROM p_child_run
           OR v_attempt.dispatch_key IS DISTINCT FROM p_dispatch
           OR v_attempt.authority IS DISTINCT FROM v_authority
           OR v_attempt.started_by<>session_user
        THEN RAISE EXCEPTION 'Publishing attempt identity differs' USING ERRCODE='AV001'; END IF;
        RETURN QUERY SELECT v_authority,NULL::uuid,r.result_bytes,r.result_sha256
            FROM pipeline.publishing_owner_attempts_v1 a
            LEFT JOIN pipeline.publishing_owner_results_v1 r ON r.run_id=a.run_id
            WHERE a.run_id=p_run;
        RETURN;
    END IF;
    INSERT INTO pipeline.publishing_owner_attempts_v1(run_id,parent_run,child_run,dispatch_key,authority)
        VALUES(p_run,p_parent_run,p_child_run,p_dispatch,v_authority) RETURNING * INTO v_attempt;
    RETURN QUERY SELECT v_authority,v_attempt.send_nonce,NULL::bytea,NULL::text;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.begin_publishing_owner_v1(UUID,TEXT,TEXT,TEXT,BYTEA,TEXT,JSONB) FROM PUBLIC;

CREATE FUNCTION pipeline.confirm_publishing_owner_v1(
    p_run UUID,p_dispatch TEXT,p_nonce UUID,p_result BYTEA)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_attempt pipeline.publishing_owner_attempts_v1%ROWTYPE;v_result JSONB;v_sha TEXT;v_old BYTEA;
BEGIN
    IF NOT pipeline.one_step_is_separate_login_v1() OR p_nonce IS NULL
       OR p_result IS NULL OR octet_length(p_result) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Publishing completion denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    SELECT * INTO v_attempt FROM pipeline.publishing_owner_attempts_v1 a WHERE a.run_id=p_run;
    IF NOT FOUND OR v_attempt.started_by<>session_user OR v_attempt.send_nonce IS DISTINCT FROM p_nonce
       OR v_attempt.dispatch_key IS DISTINCT FROM p_dispatch
       OR v_attempt.authority->>'tenant_id' IS DISTINCT FROM pipeline.current_session_tenant_v1()
    THEN RAISE EXCEPTION 'Publishing completion identity denied' USING ERRCODE='AV001'; END IF;
    v_result:=convert_from(p_result,'UTF8')::jsonb;
    IF v_result->>'dispatch_execution_key' IS DISTINCT FROM p_dispatch
       OR jsonb_typeof(v_result->'outputs') IS DISTINCT FROM 'object'
       OR jsonb_typeof(v_result->'receipt_bytes') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_result->'receipt_bytes')=0
    THEN RAISE EXCEPTION 'Publishing completion shape denied' USING ERRCODE='AV001'; END IF;
    SELECT r.result_bytes,r.result_sha256 INTO v_old,v_sha
        FROM pipeline.publishing_owner_results_v1 r WHERE r.run_id=p_run;
    IF FOUND THEN
        IF v_old IS DISTINCT FROM p_result
        THEN RAISE EXCEPTION 'Publishing completion replay differs' USING ERRCODE='AV001'; END IF;
        RETURN v_sha;
    END IF;
    INSERT INTO pipeline.publishing_owner_results_v1(run_id,result_bytes)
        VALUES(p_run,p_result) RETURNING result_sha256 INTO v_sha;
    RETURN v_sha;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.confirm_publishing_owner_v1(UUID,TEXT,UUID,BYTEA) FROM PUBLIC;
COMMIT;
