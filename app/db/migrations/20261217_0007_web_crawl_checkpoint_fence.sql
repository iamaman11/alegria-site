-- Persist the operation revision on each newly admitted Web attempt.
-- Existing immutable attempts lack a trustworthy revision field (including
-- historical availability @1/@2); do not rewrite or infer their revision.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE pipeline.web_owner_attempts_v1
    ADD COLUMN operation_revision INTEGER,
    ADD CONSTRAINT web_owner_attempt_revision_v1 CHECK (
        operation_revision IS NULL
        OR (operation_id IN ('web.public_page.fetch','web.public_pdf.fetch') AND operation_revision=1)
        OR (operation_id IN ('web.site.crawl','monitoring.availability.observe') AND operation_revision IN (1,2)));

CREATE OR REPLACE FUNCTION pipeline.begin_web_owner_effect_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_operation TEXT,p_parent_run TEXT,
    p_child_run TEXT,p_dispatch TEXT,p_parent BYTEA,p_source BYTEA)
RETURNS TABLE(state TEXT,send_permit UUID,result BYTEA,result_hash TEXT,
    allowed_hosts TEXT[],max_response_bytes INTEGER,max_redirects SMALLINT,
    timeout_seconds SMALLINT,max_pages SMALLINT,max_depth SMALLINT,
    max_total_bytes INTEGER,max_total_seconds SMALLINT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE g RECORD;b RECORD;a RECORD;receipt RECORD;policy RECORD;
    v_parent JSONB;v_node JSONB;v_port TEXT;v_effect TEXT;v_schema TEXT;
    v_artifact TEXT;v_sha TEXT;v_source_sha TEXT;v_nonce UUID;v_revision INTEGER;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.web_owner_worker_identity_v1()
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_run IS NULL OR p_instance IS NULL OR length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent_run IS NULL OR length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_child_run IS NULL OR length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_source IS NULL OR octet_length(p_source) NOT BETWEEN 1 AND 524288 THEN
        RAISE EXCEPTION 'Web owner identity or input denied' USING ERRCODE='AV001';
    END IF;
    CASE p_operation
        WHEN 'web.public_page.fetch' THEN
            v_port:='request';v_effect:='web.public_page.fetch_and_persist';v_schema:='web.public_fetch_request';
        WHEN 'web.public_pdf.fetch' THEN
            v_port:='request';v_effect:='web.public_page.fetch_and_persist';v_schema:='web.public_fetch_request';
        WHEN 'web.site.crawl' THEN
            v_port:='seed';v_effect:='web.site.crawl_and_persist';v_schema:='web.crawl_seed';
        WHEN 'monitoring.availability.observe' THEN
            v_port:='input';v_effect:='monitoring.availability.probe';v_schema:='monitoring.availability.request';
        ELSE RAISE EXCEPTION 'Web operation denied' USING ERRCODE='AV001';
    END CASE;
    -- This entry point still admits only the previously installed revisions.
    v_revision:=CASE WHEN p_operation='monitoring.availability.observe' THEN 2 ELSE 1 END;
    -- The same lock order as existing business authority and governance.
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Web installed Start missing' USING ERRCODE='AV001'; END IF;
    v_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    v_source_sha:=encode(public.digest(p_source,'sha256'),'hex');
    IF b.tenant_id IS DISTINCT FROM p_tenant OR b.policy_revision IS NULL
       OR b.policy_start_sha256 IS DISTINCT FROM v_sha OR b.issued_by=session_user
    THEN RAISE EXCEPTION 'Web exact installed Start denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM b.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR (v_parent #> '{plan,allowed_effects}') @> jsonb_build_array(v_effect) IS DISTINCT FROM TRUE
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
            WHERE n->>'instance'=p_instance)<>1 THEN
        RAISE EXCEPTION 'Web parent plan denied' USING ERRCODE='AV001';
    END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_artifact:=v_node->'inputs'->v_port->>'artifact';
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM jsonb_build_object('id',p_operation,'revision',v_revision)
       OR v_node->'permitted_effects' IS DISTINCT FROM jsonb_build_array(v_effect)
       OR v_node->'inputs' IS DISTINCT FROM
          jsonb_build_object(v_port,jsonb_build_object('source','external','artifact',v_artifact))
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'web.public_fetch.owner'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM
          jsonb_build_object('id',v_schema,'revision',1)
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_source,i) FROM generate_series(0,octet_length(p_source)-1) i)) THEN
        RAISE EXCEPTION 'Web exact operation/input denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO a FROM pipeline.web_owner_attempts_v1
        WHERE run_id=p_run AND instance_id=p_instance;
    IF FOUND THEN
        SELECT * INTO g FROM pipeline.operation_dag_run_governance_v2
            WHERE parent_workflow_run_id=p_parent_run AND canonical_run_id=p_run;
        IF NOT FOUND OR NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,b.context_key,
            b.parent_workflow_id,p_parent_run,b.plan_hash,v_sha,FALSE)
        THEN RAISE EXCEPTION 'Web exact historical governance denied' USING ERRCODE='AV001'; END IF;
        -- Legacy rows have no recorded revision. The exact historical Start
        -- above still gates their unchanged replay; NULL is never evidence of @2.
        IF a.tenant_id<>p_tenant OR a.operation_id<>p_operation
           OR (a.operation_revision IS NOT NULL AND a.operation_revision<>v_revision)
           OR a.parent_run<>p_parent_run
           OR a.child_run<>p_child_run OR a.dispatch_key<>p_dispatch
           OR a.source_sha256<>v_source_sha OR a.started_by<>session_user THEN
            RAISE EXCEPTION 'Web attempt identity conflict' USING ERRCODE='AV001';
        END IF;
        SELECT * INTO receipt FROM pipeline.web_owner_receipts_v1 WHERE dispatch_key=p_dispatch;
        IF FOUND THEN
            RETURN QUERY SELECT 'confirmed'::text,NULL::uuid,receipt.result_bytes,receipt.result_sha256,
                NULL::text[],NULL::integer,NULL::smallint,NULL::smallint,NULL::smallint,
                NULL::smallint,NULL::integer,NULL::smallint;
        ELSE
            RETURN QUERY SELECT 'uncertain'::text,NULL::uuid,NULL::bytea,NULL::text,
                NULL::text[],NULL::integer,NULL::smallint,NULL::smallint,NULL::smallint,
                NULL::smallint,NULL::integer,NULL::smallint;
        END IF;
        RETURN;
    END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,b.context_key,v_effect);
    SELECT p.* INTO policy FROM pipeline.web_owner_policies_v1 p
        WHERE p.role_name=session_user AND p.tenant_id=p_tenant AND p.context_key=b.context_key
        AND p.operation_id=CASE WHEN p_operation='web.public_pdf.fetch'
            THEN 'web.public_page.fetch' ELSE p_operation END
        AND p.expires_at>clock_timestamp()+make_interval(secs=>p.max_total_seconds)
        AND b.expires_at>clock_timestamp()+make_interval(secs=>p.max_total_seconds)
        FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Web egress policy denied' USING ERRCODE='AV001'; END IF;
    INSERT INTO pipeline.web_owner_attempts_v1
        (run_id,instance_id,tenant_id,operation_id,operation_revision,parent_run,child_run,dispatch_key,source_sha256,policy_snapshot)
        VALUES(p_run,p_instance,p_tenant,p_operation,v_revision,p_parent_run,p_child_run,p_dispatch,v_source_sha,to_jsonb(policy))
        RETURNING send_nonce INTO v_nonce;
    RETURN QUERY SELECT 'started'::text,v_nonce,NULL::bytea,NULL::text,policy.allowed_hosts,
        policy.max_response_bytes,policy.max_redirects,policy.timeout_seconds,
        policy.max_pages,policy.max_depth,policy.max_total_bytes,policy.max_total_seconds;
END;
$$;

REVOKE ALL ON FUNCTION pipeline.begin_web_owner_effect_v1(UUID,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA) FROM PUBLIC;

-- The old registration reader remains exact V1. Preserve existing
-- grants/signature; never treat an inventory @2 as the legacy crawl DTO.
CREATE OR REPLACE FUNCTION pipeline.read_raw_source_capture_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_parent_run TEXT,
    p_parent BYTEA,p_source BYTEA)
RETURNS TABLE(capture_operation TEXT,capture_run_id UUID,capture_parent_run TEXT,
    capture_child_run TEXT,capture_instance TEXT,capture_result BYTEA,capture_sha256 TEXT,
    capture_parent_sha256 TEXT,capture_source_sha256 TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE g RECORD;b RECORD;c RECORD;
    v_parent JSONB;v_node JSONB;v_input JSONB;v_artifact TEXT;v_parent_sha TEXT;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.one_step_is_separate_login_v1()
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_run IS NULL OR p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent_run IS NULL OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_source IS NULL OR octet_length(p_source) NOT BETWEEN 1 AND 524288
       OR EXISTS (
          SELECT 1 FROM pg_catalog.pg_class rel
          JOIN pg_catalog.pg_namespace ns ON ns.oid=rel.relnamespace
          WHERE (ns.nspname,rel.relname) IN (
              ('pipeline','raw_source_registration_receipts_v1'),
              ('pipeline','web_owner_attempts_v1'),
              ('pipeline','web_owner_receipts_v1'),
              ('pipeline','web_owner_policies_v1'),
              ('pipeline','operation_dag_business_runs_v1'),
              ('pipeline','operation_dag_run_governance_v2'),
              ('pipeline','operation_dag_external_source_attestations_v1'),
              ('pipeline','operation_dag_one_step_request_grants_v1'),
              ('pipeline','operation_dag_one_step_request_approvals_v1'))
            AND (has_any_column_privilege(session_user,rel.oid,'INSERT')
              OR has_any_column_privilege(session_user,rel.oid,'UPDATE')
              OR has_table_privilege(session_user,rel.oid,'DELETE')
              OR has_table_privilege(session_user,rel.oid,'TRUNCATE')))
       OR has_any_column_privilege(session_user,'pipeline.raw_source_registration_receipts_v1','SELECT')
       OR has_any_column_privilege(session_user,'pipeline.web_owner_attempts_v1','SELECT')
       OR has_any_column_privilege(session_user,'pipeline.web_owner_receipts_v1','SELECT')
       OR has_function_privilege(session_user,
          'pipeline.begin_web_owner_effect_v1(uuid,text,text,text,text,text,text,bytea,bytea)','EXECUTE')
       OR has_function_privilege(session_user,
          'pipeline.confirm_web_owner_effect_v1(text,uuid,bytea)','EXECUTE')
    THEN
        RAISE EXCEPTION 'Raw source capture reader identity denied' USING ERRCODE='AV001';
    END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_input:=convert_from(p_source,'UTF8')::jsonb;
    IF jsonb_typeof(v_input) IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_input))<>4
       OR EXISTS (SELECT 1 FROM unnest(ARRAY['context_key','capture_dispatch_key',
             'source_url','content_hash']) k
             WHERE jsonb_typeof(v_input->k) IS DISTINCT FROM 'string'
                OR btrim(v_input->>k)='')
       OR octet_length(v_input->>'context_key') NOT BETWEEN 1 AND 512
       OR octet_length(v_input->>'source_url') NOT BETWEEN 1 AND 4096
       OR v_input->>'capture_dispatch_key' !~ '^[0-9a-f]{64}$'
       OR v_input->>'content_hash' !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Raw source capture locator denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 br WHERE br.run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'Raw source business authority pending' USING ERRCODE='P0002'; END IF;
    -- The input is the explicit registration target, not the Start workspace.
    -- Web capture itself has no topic selector; its receipt remains reusable
    -- only within the exact original Start authority.
    IF b.policy_revision IS NOT NULL THEN
        IF NOT pipeline.site_architect_policy_context_matches_v1(
            b.context_key,v_input->>'context_key',p_tenant)
           OR (b.context_key COLLATE "C" ~ '^workspace[|]'
               AND b.context_key=v_input->>'context_key')
           OR NOT EXISTS (SELECT 1 FROM pipeline.tenant_context_ownership own
               WHERE own.tenant_id=p_tenant AND own.context_key=v_input->>'context_key')
        THEN RAISE EXCEPTION 'Raw source target not owned by installed workspace' USING ERRCODE='AV001'; END IF;
        IF NOT EXISTS (SELECT 1 FROM pipeline.raw_source_registration_receipts_v1 rr
                WHERE rr.run_id=p_run AND rr.instance_id=p_instance
                  AND rr.recorded_by=session_user)
        THEN
            PERFORM pipeline.require_site_architect_policy_start_v1(
                p_run,p_parent_run,p_parent,v_input->>'context_key','evidence.raw_source.register');
        END IF;
    END IF;
    SELECT * INTO g FROM pipeline.operation_dag_run_governance_v2 h
        WHERE h.parent_workflow_run_id=p_parent_run AND h.canonical_run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'Raw source governance pending' USING ERRCODE='P0002'; END IF;
    v_parent_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    IF (b.policy_revision IS NULL AND g.issued_by=session_user)
       OR (b.policy_revision IS NOT NULL AND b.policy_start_sha256 IS DISTINCT FROM v_parent_sha)
       OR b.issued_by=session_user OR g.issued_by=b.issued_by
       OR (b.policy_revision IS NULL AND g.context_key IS DISTINCT FROM v_input->>'context_key')
       OR NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,g.context_key,
            g.parent_workflow_id,p_parent_run,g.plan_hash,v_parent_sha,
            NOT EXISTS (SELECT 1 FROM pipeline.raw_source_registration_receipts_v1 rr
                WHERE rr.run_id=p_run AND rr.instance_id=p_instance
                  AND rr.recorded_by=session_user))
       OR v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR ((v_parent #> '{plan,allowed_effects}') @> '["evidence.raw_source.register"]'::jsonb) IS DISTINCT FROM TRUE
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
            WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'Raw source registration authority denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_artifact:=v_node #>> '{inputs,source,artifact}';
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM '{"id":"evidence.raw_source.register","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["evidence.raw_source.register"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('source',
            jsonb_build_object('source','external','artifact',v_artifact))
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'postgres_store'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM '{"id":"evidence.source_capture","revision":1}'::jsonb
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_source,i) FROM generate_series(0,octet_length(p_source)-1) i))
    THEN RAISE EXCEPTION 'Raw source registration exact input denied' USING ERRCODE='AV001'; END IF;
    -- The prior capture must be a committed, immutable receipt for this
    -- tenant AND business context, not merely a caller-supplied digest.
    -- Its historical authority may have expired; no new Web effect occurs.
    SELECT a.operation_id,a.run_id,a.parent_run,a.child_run,a.instance_id,
           r.result_bytes,r.result_sha256,h.parent_start_sha256,a.source_sha256
      INTO c
      FROM pipeline.web_owner_attempts_v1 a
      JOIN pipeline.web_owner_receipts_v1 r ON r.dispatch_key=a.dispatch_key
      JOIN pipeline.operation_dag_business_runs_v1 br ON br.run_id=a.run_id
      JOIN pipeline.operation_dag_run_governance_v2 h ON h.parent_workflow_run_id=a.parent_run
     WHERE a.dispatch_key=v_input->>'capture_dispatch_key'
       AND a.tenant_id=p_tenant AND br.tenant_id=p_tenant AND h.tenant_id=p_tenant
       AND br.context_key=g.context_key AND h.context_key=g.context_key
       AND h.canonical_run_id=a.run_id AND a.run_id<>p_run
       AND a.started_by=r.confirmed_by AND a.started_by<>session_user
       AND a.operation_id IN ('web.public_page.fetch','web.public_pdf.fetch','web.site.crawl')
       -- V1 registration cannot interpret a revision-2 crawl inventory.
       AND (a.operation_revision IS NULL OR a.operation_revision=1);
    IF NOT FOUND THEN
        RAISE EXCEPTION 'Raw source committed capture unavailable' USING ERRCODE='AV001';
    END IF;
    -- Opaque receipt bytes are NOT authenticated HTML. The native owner
    -- must decode the correct Web result, attest its completed History,
    -- select the exact page and re-read/verify the private archive.
    RETURN QUERY SELECT c.operation_id,c.run_id,c.parent_run,c.child_run,c.instance_id,
        c.result_bytes,c.result_sha256,c.parent_start_sha256,c.source_sha256;
END;
$$;

REVOKE ALL ON FUNCTION pipeline.read_raw_source_capture_v1(UUID,TEXT,TEXT,TEXT,BYTEA,BYTEA) FROM PUBLIC;

-- Read only the previous committed @2 checkpoint selected by the exact
-- installed Start. No new send permit, receipt or archive access is granted.
-- The result hash in the request is BLAKE3, while the durable SQL receipt
-- stores SHA256. The native caller must check BOTH against the returned
-- bytes, and attest the actual previous parent/child History before sending.
CREATE FUNCTION pipeline.read_web_crawl_checkpoint_v2(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_parent_run TEXT,
    p_parent BYTEA,p_source BYTEA)
RETURNS TABLE(previous_run_id UUID,previous_parent_run TEXT,
    previous_child_run TEXT,previous_instance TEXT,previous_result BYTEA,
    previous_sha256 TEXT,previous_parent_sha256 TEXT,previous_source_sha256 TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE b RECORD;c RECORD;
    v_parent JSONB;v_node JSONB;v_req JSONB;v_ref JSONB;v_artifact TEXT;v_sha TEXT;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.web_owner_worker_identity_v1()
       OR p_tenant IS NULL OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR NOT has_function_privilege(session_user,
          'pipeline.begin_web_owner_effect_v1(uuid,text,text,text,text,text,text,bytea,bytea)','EXECUTE')
       OR NOT has_function_privilege(session_user,
          'pipeline.confirm_web_owner_effect_v1(text,uuid,bytea)','EXECUTE')
       OR p_run IS NULL OR p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent_run IS NULL OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_source IS NULL OR octet_length(p_source) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Web crawl checkpoint identity denied' USING ERRCODE='AV001'; END IF;

    v_req:=convert_from(p_source,'UTF8')::jsonb;
    v_ref:=v_req->'resume_from';
    IF jsonb_typeof(v_req) IS DISTINCT FROM 'object'
       OR jsonb_typeof(v_ref) IS DISTINCT FROM 'object'
       OR v_req#>>'{crawl,seed,tenant_id}' IS DISTINCT FROM p_tenant
    THEN RAISE EXCEPTION 'Web crawl checkpoint request denied' USING ERRCODE='AV001'; END IF;
    IF (SELECT count(*) FROM jsonb_object_keys(v_req))<>2
       OR (SELECT count(*) FROM jsonb_object_keys(v_ref))<>2
       OR EXISTS (SELECT 1 FROM unnest(ARRAY['dispatch_key','result_content_hash']) k
           WHERE jsonb_typeof(v_ref->k) IS DISTINCT FROM 'string'
              OR v_ref->>k !~ '^[0-9a-f]{64}$')
    THEN RAISE EXCEPTION 'Web crawl checkpoint reference denied' USING ERRCODE='AV001'; END IF;

    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run FOR SHARE;
    v_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    IF NOT FOUND OR b.tenant_id IS DISTINCT FROM p_tenant OR b.context_key IS NULL
       OR b.policy_revision IS NULL OR b.policy_start_sha256 IS DISTINCT FROM v_sha
       OR b.issued_by=session_user
    THEN RAISE EXCEPTION 'Web crawl checkpoint Start denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent#>>'{plan,hash}' IS DISTINCT FROM b.plan_hash
       OR v_parent#>>'{plan,scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_parent#>>'{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR (v_parent#>'{plan,allowed_effects}') @> '["web.site.crawl_and_persist"]'::jsonb IS DISTINCT FROM TRUE
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
            WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'Web crawl checkpoint plan denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_artifact:=v_node#>>'{inputs,seed,artifact}';
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM '{"id":"web.site.crawl","revision":2}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["web.site.crawl_and_persist"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('seed',
           jsonb_build_object('source','external','artifact',v_artifact))
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'web.public_fetch.owner'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM '{"id":"web.crawl_seed","revision":2}'::jsonb
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent#>'{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_source,i) FROM generate_series(0,octet_length(p_source)-1) i))
    THEN RAISE EXCEPTION 'Web crawl checkpoint exact input denied' USING ERRCODE='AV001'; END IF;

    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,b.context_key,'web.site.crawl_and_persist');
    -- Do not expose receipt bytes to a worker without current context-bound
    -- crawl egress authority, even though no send permit is issued here.
    PERFORM 1 FROM pipeline.web_owner_policies_v1 p
        WHERE p.role_name=session_user AND p.tenant_id=p_tenant AND p.context_key=b.context_key
          AND p.operation_id='web.site.crawl'
          AND p.expires_at>clock_timestamp()+make_interval(secs=>p.max_total_seconds)
          AND b.expires_at>clock_timestamp()+make_interval(secs=>p.max_total_seconds)
        FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Web crawl checkpoint egress policy denied' USING ERRCODE='AV001'; END IF;

    SELECT a.run_id,a.parent_run,a.child_run,a.instance_id,r.result_bytes,r.result_sha256,
           h.parent_start_sha256,a.source_sha256 INTO c
      FROM pipeline.web_owner_attempts_v1 a
      JOIN pipeline.web_owner_receipts_v1 r ON r.dispatch_key=a.dispatch_key
      JOIN pipeline.operation_dag_business_runs_v1 br ON br.run_id=a.run_id
      JOIN pipeline.operation_dag_run_governance_v2 h ON h.parent_workflow_run_id=a.parent_run
     WHERE a.dispatch_key=v_ref->>'dispatch_key'
       AND a.operation_id='web.site.crawl' AND a.operation_revision=2
       AND a.run_id<>p_run AND a.tenant_id=p_tenant
       AND a.started_by=session_user AND r.confirmed_by=a.started_by
       AND br.tenant_id=p_tenant AND br.context_key=b.context_key
       AND br.policy_revision IS NOT NULL
       AND br.policy_start_sha256=h.parent_start_sha256
       AND pipeline.operation_dag_governance_matches_v2(a.run_id,p_tenant,b.context_key,
            br.parent_workflow_id,a.parent_run,br.plan_hash,br.policy_start_sha256,FALSE);
    IF NOT FOUND THEN RAISE EXCEPTION 'Web crawl committed checkpoint unavailable' USING ERRCODE='AV001'; END IF;
    RETURN QUERY SELECT c.run_id,c.parent_run,c.child_run,c.instance_id,c.result_bytes,
        c.result_sha256,c.parent_start_sha256,c.source_sha256;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_web_crawl_checkpoint_v2(UUID,TEXT,TEXT,TEXT,BYTEA,BYTEA) FROM PUBLIC;

COMMIT;
