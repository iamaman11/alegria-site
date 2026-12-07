-- Immutable subject-neutral schema revisions. Extend the existing exact
-- Start gate in place. No new grants until the native owner cutover.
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
      WHEN 'knowledge.schema.commit' THEN
        v_owner:='postgres_store';v_effect:='postgres.knowledge.schema.commit';
        v_port_schemas:='{"input":"knowledge.schema_commit_request"}';
      WHEN 'knowledge.schema.read' THEN
        v_owner:='postgres_store';v_effect:='postgres.knowledge.schema.read';
        v_port_schemas:='{"input":"knowledge.schema_read_request"}';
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
    IF p_family IS NULL OR p_family NOT IN ('publishing','google','monitoring','knowledge')
       OR (v_owner='google') IS DISTINCT FROM (p_family='google')
       OR (p_operation IN ('monitoring.observations.persist','monitoring.observations.query')) IS DISTINCT FROM (p_family='monitoring')
       OR (p_operation IN ('knowledge.schema.commit','knowledge.schema.read')) IS DISTINCT FROM (p_family='knowledge')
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

CREATE TABLE kb.knowledge_schema_revisions_v1 (
    context_key TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    schema_key TEXT NOT NULL CHECK(schema_key COLLATE "C" ~ '^[a-z0-9][a-z0-9_-]{0,63}$'),
    revision BIGINT NOT NULL CHECK(revision>0),
    schema_doc JSONB NOT NULL CHECK(jsonb_typeof(schema_doc)='object'),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(context_key,schema_key,revision),
    CHECK(octet_length(schema_doc::text)<=524288)
);
CREATE TABLE pipeline.knowledge_schema_commit_receipts_v1 (
    run_id UUID PRIMARY KEY REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    context_key TEXT NOT NULL,
    schema_key TEXT NOT NULL,
    revision BIGINT NOT NULL,
    FOREIGN KEY(context_key,schema_key,revision)
        REFERENCES kb.knowledge_schema_revisions_v1(context_key,schema_key,revision)
);
ALTER TABLE kb.knowledge_schema_revisions_v1 ENABLE ROW LEVEL SECURITY;
ALTER TABLE pipeline.knowledge_schema_commit_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON kb.knowledge_schema_revisions_v1,pipeline.knowledge_schema_commit_receipts_v1 FROM PUBLIC;

CREATE FUNCTION kb.guard_knowledge_schema_revision_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_tenant TEXT;v_current BIGINT;
BEGIN
    IF TG_OP<>'INSERT' THEN
        RAISE EXCEPTION 'Knowledge schema revisions are immutable' USING ERRCODE='AV001';
    END IF;
    SELECT o.tenant_id INTO v_tenant FROM pipeline.tenant_context_ownership o
        WHERE o.context_key=NEW.context_key;
    IF NOT FOUND
       OR NEW.context_key COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NEW.schema_doc#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR NEW.schema_doc#>>'{scope,site_key}' IS DISTINCT FROM split_part(NEW.context_key,'|',2)
       OR NEW.schema_doc#>>'{scope,topic_key}' IS DISTINCT FROM split_part(NEW.context_key,'|',3)
       OR NEW.schema_doc->>'schema_key' IS DISTINCT FROM NEW.schema_key
       OR NEW.schema_doc->'revision' IS DISTINCT FROM to_jsonb(NEW.revision)
    THEN RAISE EXCEPTION 'Knowledge schema identity denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(
        'knowledge-schema|'||NEW.context_key||'|'||NEW.schema_key,0));
    SELECT coalesce(max(r.revision),0) INTO v_current FROM kb.knowledge_schema_revisions_v1 r
        WHERE r.context_key=NEW.context_key AND r.schema_key=NEW.schema_key;
    IF v_current=9223372036854775807 OR NEW.revision<>v_current+1
    THEN RAISE EXCEPTION 'Knowledge schema revision conflict' USING ERRCODE='AV005'; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION kb.guard_knowledge_schema_revision_v1() FROM PUBLIC;
CREATE TRIGGER knowledge_schema_revision_guard
    BEFORE INSERT OR UPDATE OR DELETE ON kb.knowledge_schema_revisions_v1
    FOR EACH ROW EXECUTE FUNCTION kb.guard_knowledge_schema_revision_v1();
CREATE TRIGGER knowledge_schema_no_truncate
    BEFORE TRUNCATE ON kb.knowledge_schema_revisions_v1
    FOR EACH STATEMENT EXECUTE FUNCTION kb.guard_knowledge_schema_revision_v1();
CREATE TRIGGER knowledge_schema_receipt_immutable
    BEFORE UPDATE OR DELETE ON pipeline.knowledge_schema_commit_receipts_v1
    FOR EACH ROW EXECUTE FUNCTION kb.guard_knowledge_schema_revision_v1();
CREATE TRIGGER knowledge_schema_receipt_no_truncate
    BEFORE TRUNCATE ON pipeline.knowledge_schema_commit_receipts_v1
    FOR EACH STATEMENT EXECUTE FUNCTION kb.guard_knowledge_schema_revision_v1();

CREATE FUNCTION pipeline.knowledge_schema_request_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_operation TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_auth JSONB;v_req JSONB;v_scope JSONB;v_source JSONB;v_context TEXT;
BEGIN
    IF p_operation NOT IN ('knowledge.schema.commit','knowledge.schema.read')
       OR p_operation IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Knowledge schema request denied' USING ERRCODE='AV001'; END IF;
    SELECT jsonb_agg(get_byte(p_input,idx) ORDER BY idx) INTO v_source
        FROM generate_series(0,octet_length(p_input)-1) AS bytes(idx);
    v_auth:=pipeline.require_exact_observation_start_v1(
        p_run,p_parent_run,p_parent,p_operation,jsonb_build_object('input',v_source),'knowledge');
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_scope:=CASE WHEN p_operation='knowledge.schema.commit' THEN v_req#>'{schema,scope}'
        ELSE v_req->'scope' END;
    v_context:='topic|'||(v_scope->>'site_key')||'|'||(v_scope->>'topic_key');
    IF v_scope->>'tenant_id' IS DISTINCT FROM v_auth->>'tenant_id'
       OR v_context IS DISTINCT FROM v_auth->>'context_key'
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership o
           WHERE o.context_key=v_context AND o.tenant_id=v_auth->>'tenant_id')
    THEN RAISE EXCEPTION 'Knowledge schema scope denied' USING ERRCODE='AV001'; END IF;
    RETURN v_req;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.knowledge_schema_request_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.commit_knowledge_schema_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_schema JSONB;v_context TEXT;v_key TEXT;
    v_expected BIGINT;v_revision BIGINT;v_current BIGINT;v_sha TEXT;v_stored JSONB;
    v_old pipeline.knowledge_schema_commit_receipts_v1%ROWTYPE;
BEGIN
    v_req:=pipeline.knowledge_schema_request_v1(
        p_run,p_parent_run,p_parent,p_input,'knowledge.schema.commit');
    v_schema:=v_req->'schema';v_key:=v_schema->>'schema_key';
    v_context:='topic|'||(v_schema#>>'{scope,site_key}')||'|'||(v_schema#>>'{scope,topic_key}');
    IF p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_req->>'expected_revision','') !~ '^[0-9]+$'
       OR coalesce(v_schema->>'revision','') !~ '^[0-9]+$'
       OR jsonb_typeof(v_req->'expected_revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_schema->'revision') IS DISTINCT FROM 'number'
       OR (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_schema->>'revision')::numeric>9223372036854775807
    THEN RAISE EXCEPTION 'Knowledge schema input denied' USING ERRCODE='AV003'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;
    v_revision:=(v_schema->>'revision')::bigint;
    IF v_revision<>v_expected+1
    THEN RAISE EXCEPTION 'Knowledge schema revision invalid' USING ERRCODE='AV003'; END IF;
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_old FROM pipeline.knowledge_schema_commit_receipts_v1 r WHERE r.run_id=p_run;
    IF FOUND THEN
        IF v_old.dispatch_key IS DISTINCT FROM p_dispatch OR v_old.input_sha256 IS DISTINCT FROM v_sha
           OR v_old.context_key IS DISTINCT FROM v_context OR v_old.schema_key IS DISTINCT FROM v_key
           OR v_old.revision IS DISTINCT FROM v_revision
        THEN RAISE EXCEPTION 'Knowledge schema receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        PERFORM pg_advisory_xact_lock(hashtextextended(
            'knowledge-schema|'||v_context||'|'||v_key,0));
        SELECT coalesce(max(r.revision),0) INTO v_current FROM kb.knowledge_schema_revisions_v1 r
            WHERE r.context_key=v_context AND r.schema_key=v_key;
        IF v_current<>v_expected
        THEN RAISE EXCEPTION 'Knowledge schema revision conflict' USING ERRCODE='AV005'; END IF;
        INSERT INTO kb.knowledge_schema_revisions_v1(context_key,schema_key,revision,schema_doc)
            VALUES(v_context,v_key,v_revision,v_schema);
        INSERT INTO pipeline.knowledge_schema_commit_receipts_v1(
            run_id,dispatch_key,input_sha256,context_key,schema_key,revision)
            VALUES(p_run,p_dispatch,v_sha,v_context,v_key,v_revision);
    END IF;
    SELECT r.schema_doc INTO v_stored FROM kb.knowledge_schema_revisions_v1 r
        WHERE r.context_key=v_context AND r.schema_key=v_key AND r.revision=v_revision;
    IF v_stored IS DISTINCT FROM v_schema
    THEN RAISE EXCEPTION 'Knowledge schema receipt readback mismatch' USING ERRCODE='AV003'; END IF;
    RETURN jsonb_build_object('schema',v_stored,'dispatch_key',p_dispatch,
        'previous_revision',v_expected);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_knowledge_schema_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.read_knowledge_schema_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_key TEXT;v_kind TEXT;v_revision BIGINT;v_schema JSONB;
BEGIN
    v_req:=pipeline.knowledge_schema_request_v1(
        p_run,p_parent_run,p_parent,p_input,'knowledge.schema.read');
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_key:=v_req->>'schema_key';v_kind:=v_req#>>'{version,kind}';
    IF coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_kind,'') NOT IN ('current','exact')
    THEN RAISE EXCEPTION 'Knowledge schema lookup denied' USING ERRCODE='AV003'; END IF;
    IF v_kind='exact' THEN
        IF coalesce(v_req#>>'{version,revision}','') !~ '^[0-9]+$'
           OR jsonb_typeof(v_req#>'{version,revision}') IS DISTINCT FROM 'number'
           OR (v_req#>>'{version,revision}')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'Knowledge schema lookup revision invalid' USING ERRCODE='AV003'; END IF;
        v_revision:=(v_req#>>'{version,revision}')::bigint;
    END IF;
    SELECT r.schema_doc INTO v_schema FROM kb.knowledge_schema_revisions_v1 r
        WHERE r.context_key=v_context AND r.schema_key=v_key
          AND (v_revision IS NULL OR r.revision=v_revision)
        ORDER BY r.revision DESC LIMIT 1;
    IF NOT FOUND THEN RETURN jsonb_build_object('kind','not_found'); END IF;
    RETURN jsonb_build_object('kind','found','schema',v_schema);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_knowledge_schema_v1(UUID,TEXT,BYTEA,BYTEA) FROM PUBLIC;

COMMIT;
