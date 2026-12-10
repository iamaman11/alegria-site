-- Web capture remains in the exact Start authority. Registration binds a
-- specific owned site/topic in the immutable PG receipt; readers must never
-- substitute the workspace or tenant for that target.
BEGIN;
SET LOCAL lock_timeout='5s';

-- Historical registration required target = Start context. Populate ONLY
-- the newly introduced field from that existing immutable authority.
ALTER TABLE pipeline.raw_source_registration_receipts_v1 ADD COLUMN context_key TEXT;
ALTER TABLE pipeline.raw_source_registration_receipts_v1
    DISABLE TRIGGER raw_source_registration_receipt_immutable;
UPDATE pipeline.raw_source_registration_receipts_v1 r SET context_key=b.context_key
    FROM pipeline.operation_dag_business_runs_v1 b
    WHERE b.run_id=r.run_id AND b.tenant_id=r.tenant_id;
ALTER TABLE pipeline.raw_source_registration_receipts_v1
    ENABLE TRIGGER raw_source_registration_receipt_immutable;
ALTER TABLE pipeline.raw_source_registration_receipts_v1
    ALTER COLUMN context_key SET NOT NULL,
    ADD CONSTRAINT raw_source_registration_context_v1
        CHECK (octet_length(context_key) BETWEEN 1 AND 512),
    ADD CONSTRAINT raw_source_registration_owned_context_v1
        FOREIGN KEY(context_key) REFERENCES pipeline.tenant_context_ownership(context_key);
CREATE INDEX raw_source_registration_context_lookup_v1
    ON pipeline.raw_source_registration_receipts_v1(tenant_id,context_key,page_id);

-- The existing raw writer is not function-only: it can INSERT the two raw
-- snapshot tables. Admit exactly that existing exception for this effect,
-- never UPDATE/DELETE or unrelated table INSERT.
CREATE OR REPLACE FUNCTION pipeline.require_site_architect_policy_start_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_context TEXT,p_effect TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    b pipeline.operation_dag_business_runs_v1%ROWTYPE;
    p pipeline.site_architect_execution_policies_v1%ROWTYPE;
    v_sha TEXT;
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.one_step_is_separate_login_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_run IS NULL OR p_parent_run IS NULL OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_effect IS NULL OR p_effect COLLATE "C" !~ '^[a-z][a-z0-9._-]{0,127}$'
       OR EXISTS(SELECT 1 FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace
           WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
           AND t.relkind IN ('r','p','v','m','f')
           AND ((has_any_column_privilege(session_user,t.oid,'INSERT')
               AND NOT (p_effect='evidence.raw_source.register'
                 AND n.nspname='raw' AND t.relname IN ('pages','sections')))
             OR has_any_column_privilege(session_user,t.oid,'UPDATE')
             OR has_table_privilege(session_user,t.oid,'DELETE')
             OR has_table_privilege(session_user,t.oid,'TRUNCATE')))
    THEN RAISE EXCEPTION 'Installed policy owner identity denied' USING ERRCODE='AV001'; END IF;
    -- Verify the exact declared effect in the admitted plan, not a prefix
    -- or an arbitrary effect name supplied to the function by an owner.
    IF NOT (convert_from(p_parent,'UTF8')::jsonb#>'{plan,allowed_effects}'
            @> jsonb_build_array(p_effect))
       OR NOT EXISTS(
           SELECT 1 FROM jsonb_array_elements(
               convert_from(p_parent,'UTF8')::jsonb#>'{plan,nodes}') n
           WHERE n->'permitted_effects' @> jsonb_build_array(p_effect))
    THEN RAISE EXCEPTION 'Installed policy planned effect denied' USING ERRCODE='AV001'; END IF;
    v_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run FOR SHARE;
    IF NOT FOUND OR b.tenant_id IS DISTINCT FROM v_tenant OR NOT pipeline.site_architect_policy_context_matches_v1(b.context_key,p_context,v_tenant)
       OR b.policy_start_sha256 IS DISTINCT FROM v_sha OR b.policy_revision IS NULL
       OR b.issued_by=session_user OR b.revoked_at IS NOT NULL OR b.expires_at<=clock_timestamp()
       OR has_table_privilege(b.issued_by,'pipeline.operation_dag_business_runs_v1','INSERT')
       OR has_table_privilege(b.issued_by,'pipeline.operation_dag_business_runs_v1','UPDATE')
    THEN RAISE EXCEPTION 'Installed policy exact Start denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO p FROM pipeline.site_architect_execution_policies_v1
        WHERE start_role=b.issued_by AND context_key=b.context_key AND tenant_id=b.tenant_id
          AND principal_id=b.policy_principal_id AND revision=b.policy_revision AND enabled FOR SHARE;
    IF NOT FOUND OR NOT (p_effect=ANY(p.allowed_effects))
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership
          WHERE tenant_id=v_tenant AND context_key=p_context)
    THEN RAISE EXCEPTION 'Installed policy revoked or effect denied' USING ERRCODE='AV001'; END IF;
    IF NOT EXISTS(SELECT 1 FROM pipeline.operation_dag_run_governance_v2
        WHERE canonical_run_id=p_run) THEN
        INSERT INTO pipeline.operation_dag_run_governance_v2(
            parent_workflow_run_id,canonical_run_id,tenant_id,context_key,parent_workflow_id,
            parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
        VALUES(p_parent_run,p_run,v_tenant,b.context_key,b.parent_workflow_id,
            'AlegriaOperationDagV2Workflow','alegria-operation-dag-v2',b.plan_hash,v_sha,b.expires_at);
    END IF;
    IF NOT pipeline.operation_dag_governance_matches_v2(p_run,v_tenant,b.context_key,
        b.parent_workflow_id,p_parent_run,b.plan_hash,v_sha,TRUE)
    THEN RAISE EXCEPTION 'Installed policy parent Run ID denied' USING ERRCODE='AV001'; END IF;
END;
$$;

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
    v_artifact TEXT;v_sha TEXT;v_source_sha TEXT;v_nonce UUID;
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
        WHEN 'web.site.crawl' THEN
            v_port:='seed';v_effect:='web.site.crawl_and_persist';v_schema:='web.crawl_seed';
        WHEN 'monitoring.availability.observe' THEN
            v_port:='input';v_effect:='monitoring.availability.probe';v_schema:='monitoring.availability.request';
        ELSE RAISE EXCEPTION 'Web operation denied' USING ERRCODE='AV001';
    END CASE;
    -- The same lock order as existing business authority and governance.
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'Web business authority missing' USING ERRCODE='P0002'; END IF;
    -- The installed Start policy supplies governance on the first attempt.
    -- A receipt/uncertain attempt is read-only recovery, never a new permit.
    IF b.policy_revision IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM pipeline.web_owner_attempts_v1
        WHERE run_id=p_run AND instance_id=p_instance)
    THEN
        PERFORM pipeline.require_site_architect_policy_start_v1(
            p_run,p_parent_run,p_parent,b.context_key,v_effect);
    END IF;
    SELECT * INTO g FROM pipeline.operation_dag_run_governance_v2
        WHERE parent_workflow_run_id=p_parent_run AND canonical_run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'Web governance missing' USING ERRCODE='P0002'; END IF;
    v_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    v_source_sha:=encode(public.digest(p_source,'sha256'),'hex');
    IF (b.policy_revision IS NULL AND g.issued_by=session_user)
       OR (b.policy_revision IS NOT NULL AND b.policy_start_sha256 IS DISTINCT FROM v_sha)
       OR b.issued_by=session_user OR g.issued_by=b.issued_by
       OR NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,g.context_key,
            g.parent_workflow_id,p_parent_run,g.plan_hash,v_sha,FALSE) THEN
        RAISE EXCEPTION 'Web exact independent governance denied' USING ERRCODE='AV001';
    END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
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
       OR v_node->'operation' IS DISTINCT FROM jsonb_build_object('id',p_operation,'revision',1)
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
        IF a.tenant_id<>p_tenant OR a.operation_id<>p_operation OR a.parent_run<>p_parent_run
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
    IF NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,g.context_key,
        g.parent_workflow_id,p_parent_run,g.plan_hash,v_sha,TRUE) THEN
        RAISE EXCEPTION 'Web first effect requires active authority' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO policy FROM pipeline.web_owner_policies_v1
        WHERE role_name=session_user AND tenant_id=p_tenant AND operation_id=p_operation
        AND expires_at>clock_timestamp() FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Web egress policy denied' USING ERRCODE='AV001'; END IF;
    INSERT INTO pipeline.web_owner_attempts_v1
        (run_id,instance_id,tenant_id,operation_id,parent_run,child_run,dispatch_key,source_sha256,policy_snapshot)
        VALUES(p_run,p_instance,p_tenant,p_operation,p_parent_run,p_child_run,p_dispatch,v_source_sha,to_jsonb(policy))
        RETURNING send_nonce INTO v_nonce;
    RETURN QUERY SELECT 'started'::text,v_nonce,NULL::bytea,NULL::text,policy.allowed_hosts,
        policy.max_response_bytes,policy.max_redirects,policy.timeout_seconds,
        policy.max_pages,policy.max_depth,policy.max_total_bytes,policy.max_total_seconds;
END;
$$;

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
       AND a.operation_id IN ('web.public_page.fetch','web.site.crawl');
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

CREATE OR REPLACE FUNCTION pipeline.record_raw_source_registration_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_parent_run TEXT,p_child_run TEXT,
    p_dispatch TEXT,p_parent BYTEA,p_source BYTEA,p_page_id BIGINT)
RETURNS TABLE(receipt_id UUID,page_id BIGINT,section_ids BIGINT[],final_url TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE c RECORD;r RECORD;p RECORD;v_input JSONB;v_capture JSONB;v_page JSONB;
    v_source_sha TEXT;v_sections BIGINT[];v_final_url TEXT;v_captured_at TIMESTAMPTZ;
BEGIN
    IF p_child_run IS NULL OR octet_length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR (p_page_id IS NOT NULL AND p_page_id<=0)
       OR has_any_column_privilege(session_user,'raw.pages','UPDATE')
       OR has_any_column_privilege(session_user,'raw.sections','UPDATE')
       OR has_table_privilege(session_user,'raw.pages','DELETE')
       OR has_table_privilege(session_user,'raw.sections','DELETE')
       OR has_table_privilege(session_user,'raw.pages','TRUNCATE')
       OR has_table_privilege(session_user,'raw.sections','TRUNCATE')
    THEN RAISE EXCEPTION 'Raw source receipt owner identity denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO STRICT c FROM pipeline.read_raw_source_capture_v1(
        p_run,p_instance,p_tenant,p_parent_run,p_parent,p_source);
    v_input:=convert_from(p_source,'UTF8')::jsonb;
    v_source_sha:=encode(public.digest(p_source,'sha256'),'hex');
    SELECT * INTO r FROM pipeline.raw_source_registration_receipts_v1 rr
        WHERE rr.run_id=p_run AND rr.instance_id=p_instance;
    IF FOUND THEN
        IF r.tenant_id<>p_tenant OR r.context_key IS DISTINCT FROM v_input->>'context_key'
           OR r.parent_run<>p_parent_run OR r.child_run<>p_child_run
           OR r.dispatch_key<>p_dispatch OR r.source_sha256<>v_source_sha
           OR r.capture_dispatch_key<>v_input->>'capture_dispatch_key'
           OR r.capture_sha256<>c.capture_sha256 OR r.recorded_by<>session_user
           OR (p_page_id IS NOT NULL AND p_page_id<>r.page_id)
        THEN RAISE EXCEPTION 'Raw source registration receipt conflict' USING ERRCODE='AV001'; END IF;
        RETURN QUERY SELECT r.receipt_id,r.page_id,r.section_ids,r.final_url;
        RETURN;
    END IF;
    IF p_page_id IS NULL THEN RETURN; END IF;
    -- The trusted native worker checks canonical typed Web result, actual
    -- History and BLAKE3 of the returned archive bytes. SQL independently
    -- binds the row to the immutable Web receipt and storage projection.
    v_capture:=convert_from(c.capture_result,'UTF8')::jsonb;
    IF v_capture->>'tenant_id' IS DISTINCT FROM p_tenant
    THEN RAISE EXCEPTION 'Raw source capture tenant mismatch' USING ERRCODE='AV001'; END IF;
    IF c.capture_operation='web.public_page.fetch' THEN
        v_page:=v_capture;
        IF v_page->>'source_url' IS DISTINCT FROM v_input->>'source_url'
           OR v_page->>'content_hash' IS DISTINCT FROM v_input->>'content_hash'
        THEN RAISE EXCEPTION 'Raw source page selection denied' USING ERRCODE='AV001'; END IF;
    ELSE
        IF (SELECT count(*) FROM jsonb_array_elements(v_capture->'pages') page
              WHERE page #>> '{target,url}'=v_input->>'source_url'
                AND page->>'content_hash'=v_input->>'content_hash')<>1
        THEN RAISE EXCEPTION 'Raw source crawl selection denied' USING ERRCODE='AV001'; END IF;
        SELECT page INTO v_page FROM jsonb_array_elements(v_capture->'pages') page
          WHERE page #>> '{target,url}'=v_input->>'source_url'
            AND page->>'content_hash'=v_input->>'content_hash';
    END IF;
    v_final_url:=v_page->>'final_url';
    IF c.capture_operation='web.public_page.fetch' THEN
        IF v_page->>'captured_at_utc' IS NULL OR right(v_page->>'captured_at_utc',1)<>'Z'
        THEN RAISE EXCEPTION 'Raw source capture UTC timestamp missing' USING ERRCODE='AV001'; END IF;
        v_captured_at:=(v_page->>'captured_at_utc')::timestamptz;
    ELSE
        v_captured_at:=to_timestamp((v_page->>'captured_at_unix_millis')::bigint::double precision / 1000);
    END IF;
    IF v_captured_at IS NULL OR NOT isfinite(v_captured_at) OR v_captured_at>clock_timestamp()
    THEN RAISE EXCEPTION 'Raw source capture timestamp denied' USING ERRCODE='AV001'; END IF;
    SELECT rp.*,rp.xmin AS write_xid INTO p FROM raw.pages rp WHERE rp.id=p_page_id FOR UPDATE;
    IF NOT FOUND OR p.write_xid IS DISTINCT FROM pg_current_xact_id()::xid
       OR p.tenant_id IS DISTINCT FROM p_tenant
       OR p.url IS DISTINCT FROM v_input->>'source_url'
       OR p.final_url IS DISTINCT FROM v_final_url
       OR p.snapshot_at IS DISTINCT FROM v_captured_at
       OR p.crawled_at IS DISTINCT FROM v_captured_at
       OR p.content_hash IS DISTINCT FROM v_input->>'content_hash'
       OR p.raw_html IS NULL OR octet_length(p.raw_html) NOT BETWEEN 1 AND 2097152
       OR p.raw_html_bytes IS DISTINCT FROM octet_length(p.raw_html)
       OR p.raw_html_bytes::text IS DISTINCT FROM v_page->>'body_bytes'
       OR p.source_observation->>'capture_dispatch_key' IS DISTINCT FROM v_input->>'capture_dispatch_key'
       OR p.source_observation->>'capture_sha256' IS DISTINCT FROM c.capture_sha256
       OR p.source_observation->>'registration_dispatch_key' IS DISTINCT FROM p_dispatch
    THEN RAISE EXCEPTION 'Raw source persisted snapshot differs from capture' USING ERRCODE='AV001'; END IF;
    SELECT coalesce(array_agg(s.id ORDER BY s.section_order,s.id),ARRAY[]::bigint[])
        INTO v_sections FROM raw.sections s WHERE s.page_id=p_page_id;
    IF EXISTS (SELECT 1 FROM raw.sections s WHERE s.page_id=p_page_id
            AND (s.xmin IS DISTINCT FROM pg_current_xact_id()::xid
              OR s.tenant_id IS DISTINCT FROM p_tenant
              OR s.content_hash IS NULL OR s.content_hash !~ '^[0-9a-f]{64}$'))
    THEN RAISE EXCEPTION 'Raw source persisted sections denied' USING ERRCODE='AV001'; END IF;
    INSERT INTO pipeline.raw_source_registration_receipts_v1 AS rr
        (run_id,instance_id,tenant_id,context_key,parent_run,child_run,dispatch_key,source_sha256,
         capture_dispatch_key,capture_sha256,page_id,section_ids,final_url)
    VALUES(p_run,p_instance,p_tenant,v_input->>'context_key',p_parent_run,p_child_run,p_dispatch,v_source_sha,
           v_input->>'capture_dispatch_key',c.capture_sha256,p_page_id,v_sections,v_final_url)
    RETURNING rr.* INTO r;
    RETURN QUERY SELECT r.receipt_id,r.page_id,r.section_ids,r.final_url;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.source_catalog_rows_v1(
    v_context TEXT,v_tenant TEXT,v_source TEXT,v_snapshot TEXT,
    v_after_source TEXT,v_after_snapshot TEXT,v_limit INTEGER,v_filter JSONB DEFAULT '{}'::jsonb)
RETURNS JSONB LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT coalesce(jsonb_agg(q.doc ORDER BY q.source_key COLLATE "C",q.snapshot_ref COLLATE "C"),'[]'::jsonb)
    FROM (
        SELECT all_sources.source_key,all_sources.snapshot_ref,all_sources.doc
        FROM (
            SELECT 'authored:'||a.source_key AS source_key,a.snapshot_key AS snapshot_ref,
                jsonb_build_object('kind','authored','summary',a.summary,
                    'latest_observed_at_utc_seconds',observations.latest_observed,
                    'observation_count',observations.observation_count,
                    'recorded_at_utc_seconds',floor(extract(epoch FROM a.recorded_at))::bigint) AS doc
            FROM kb.authored_source_snapshots_v1 a
            JOIN LATERAL (
                SELECT max(r.observed_at_utc_seconds) AS latest_observed,
                    count(DISTINCT r.observed_at_utc_seconds) AS observation_count
                FROM pipeline.authored_source_receipts_v1 r
                JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
                WHERE r.context_key=a.context_key AND r.source_key=a.source_key
                    AND r.snapshot_key=a.snapshot_key AND b.tenant_id=v_tenant
                    AND pipeline.site_architect_policy_context_matches_v1(
                        b.context_key,r.context_key,v_tenant)
            ) observations ON observations.observation_count>0
            WHERE a.context_key=v_context AND a.summary#>>'{scope,tenant_id}'=v_tenant
              AND (v_filter->>'origin' IS NULL OR a.summary->>'origin'=v_filter->>'origin')
              AND (v_filter->>'observed_from_utc_seconds' IS NULL OR
                  (a.summary->>'observed_at_utc_seconds')::numeric >= (v_filter->>'observed_from_utc_seconds')::numeric)
              AND (v_filter->>'observed_to_utc_seconds' IS NULL OR
                  (a.summary->>'observed_at_utc_seconds')::numeric <= (v_filter->>'observed_to_utc_seconds')::numeric)
              AND (v_filter->>'query' IS NULL OR
                  strpos(lower(a.material->>'text'),lower(v_filter->>'query'))>0 OR
                  strpos(lower(a.summary->>'origin_reference'),lower(v_filter->>'query'))>0)
            UNION ALL
            SELECT p.final_url,format('pg-page:%s:%s',p.id,p.content_hash),
                jsonb_build_object('kind','captured','source_key',p.final_url,
                    'snapshot_ref',format('pg-page:%s:%s',p.id,p.content_hash),
                    'requested_url',p.url,'redirect_chain',p.redirect_chain,
                    'content_type',p.content_type,'content_hash',p.content_hash,
                    'observed_at_utc_seconds',floor(extract(epoch FROM p.snapshot_at))::bigint,
                    'recorded_at_utc_seconds',floor(extract(epoch FROM r.recorded_at))::bigint,
                    'section_ids',to_jsonb(r.section_ids))
            FROM raw.pages p
            JOIN pipeline.raw_source_registration_receipts_v1 r ON r.page_id=p.id
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            WHERE p.tenant_id=v_tenant AND r.tenant_id=v_tenant
              AND b.tenant_id=v_tenant AND r.context_key=v_context
              AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant)
              AND (v_filter->>'origin' IS NULL OR v_filter->>'origin'='captured')
              AND (v_filter->>'observed_from_utc_seconds' IS NULL OR
                  floor(extract(epoch FROM p.snapshot_at)) >= (v_filter->>'observed_from_utc_seconds')::numeric)
              AND (v_filter->>'observed_to_utc_seconds' IS NULL OR
                  floor(extract(epoch FROM p.snapshot_at)) <= (v_filter->>'observed_to_utc_seconds')::numeric)
              AND (v_filter->>'query' IS NULL OR
                  strpos(lower(p.final_url),lower(v_filter->>'query'))>0 OR
                  strpos(lower(p.url),lower(v_filter->>'query'))>0 OR
                  EXISTS(SELECT 1 FROM raw.sections s WHERE s.page_id=p.id
                      AND s.tenant_id=v_tenant AND s.id=ANY(r.section_ids)
                      AND strpos(lower(s.content_md),lower(v_filter->>'query'))>0))
              AND r.final_url=p.final_url AND p.final_url LIKE 'https://%'
              AND p.source_observation->>'capture_dispatch_key'=r.capture_dispatch_key
              AND p.source_observation->>'capture_sha256'=r.capture_sha256
              AND p.source_observation->>'registration_dispatch_key'=r.dispatch_key
        ) all_sources
        WHERE (v_source IS NULL OR all_sources.source_key=v_source)
          AND (v_snapshot IS NULL OR all_sources.snapshot_ref=v_snapshot)
          AND (v_after_source IS NULL OR
              (all_sources.source_key COLLATE "C",all_sources.snapshot_ref COLLATE "C")>
              (v_after_source COLLATE "C",v_after_snapshot COLLATE "C"))
        ORDER BY all_sources.source_key COLLATE "C",all_sources.snapshot_ref COLLATE "C"
        LIMIT v_limit
    ) q
$$;

CREATE OR REPLACE FUNCTION pipeline.source_observation_rows_v1(
    v_context TEXT,v_tenant TEXT,v_source TEXT)
RETURNS TABLE(snapshot_ref TEXT,observed_at BIGINT,recorded_at BIGINT)
LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
            SELECT r.snapshot_key AS snapshot_ref,r.observed_at_utc_seconds AS observed_at,
                floor(extract(epoch FROM min(r.recorded_at)))::bigint AS recorded_at
            FROM pipeline.authored_source_receipts_v1 r
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            JOIN kb.authored_source_snapshots_v1 a ON a.context_key=r.context_key
                AND a.source_key=r.source_key AND a.snapshot_key=r.snapshot_key
            WHERE r.context_key=v_context AND b.tenant_id=v_tenant
              AND pipeline.site_architect_policy_context_matches_v1(
                  b.context_key,r.context_key,v_tenant)
              AND a.summary#>>'{scope,tenant_id}'=v_tenant AND 'authored:'||r.source_key=v_source
            GROUP BY r.snapshot_key,r.observed_at_utc_seconds
            UNION ALL
            SELECT format('pg-page:%s:%s',p.id,p.content_hash),
                floor(extract(epoch FROM p.snapshot_at))::bigint,
                floor(extract(epoch FROM r.recorded_at))::bigint
            FROM raw.pages p
            JOIN pipeline.raw_source_registration_receipts_v1 r ON r.page_id=p.id
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            WHERE p.tenant_id=v_tenant AND r.tenant_id=v_tenant
              AND b.tenant_id=v_tenant AND r.context_key=v_context
              AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant)
              AND r.final_url=p.final_url AND p.final_url=v_source AND p.final_url LIKE 'https://%'
              AND p.source_observation->>'capture_dispatch_key'=r.capture_dispatch_key
              AND p.source_observation->>'capture_sha256'=r.capture_sha256
              AND p.source_observation->>'registration_dispatch_key'=r.dispatch_key

$$;

CREATE OR REPLACE FUNCTION pipeline.resolve_knowledge_source_section_v1(
    v_context TEXT,v_tenant TEXT,v_scope JSONB,v_identity JSONB)
RETURNS JSONB LANGUAGE plpgsql STABLE STRICT SET search_path=pg_catalog AS $$
DECLARE v_source TEXT:=v_identity->>'source_key';v_snapshot TEXT:=v_identity->>'snapshot_ref';
    v_section TEXT:=v_identity->>'section_id';v_authored JSONB;v_captured JSONB;
    v_captured_hash TEXT;v_observed BIGINT;
BEGIN
    IF v_source LIKE 'authored:%' THEN
        SELECT material INTO v_authored FROM kb.authored_source_snapshots_v1
            WHERE context_key=v_context AND source_key=substring(v_source FROM 10) AND snapshot_key=v_snapshot;
    ELSIF v_section COLLATE "C" ~ '^[1-9][0-9]{0,18}$' THEN
        IF v_section::numeric<=9223372036854775807 THEN
            -- The final URL is the source identity; the requested URL remains
            -- in the immutable capture. Never treat a redirect alias as authority.
            SELECT jsonb_build_object('scope',v_scope,'source',
                jsonb_build_object('source_key',p.final_url,'snapshot_ref',format('pg-page:%s:%s',p.id,p.content_hash),
                    'section_id',s.id::text),'text',s.content_md),s.content_hash,
                floor(extract(epoch FROM p.snapshot_at))::bigint
                INTO v_captured,v_captured_hash,v_observed
                FROM raw.sections s JOIN raw.pages p ON p.id=s.page_id
                JOIN pipeline.raw_source_registration_receipts_v1 r ON r.page_id=p.id
                JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
                WHERE s.id=v_section::bigint AND s.tenant_id=v_tenant AND p.tenant_id=v_tenant
                  AND r.tenant_id=v_tenant AND b.tenant_id=v_tenant AND r.context_key=v_context
              AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant)
                  AND s.id=ANY(r.section_ids) AND p.final_url=v_source AND r.final_url=p.final_url
                  AND p.final_url LIKE 'https://%'
                  AND p.source_observation->>'capture_dispatch_key'=r.capture_dispatch_key
                  AND p.source_observation->>'capture_sha256'=r.capture_sha256
                  AND p.source_observation->>'registration_dispatch_key'=r.dispatch_key
                  AND v_snapshot=format('pg-page:%s:%s',p.id,p.content_hash)
                  AND s.content_md IS NOT NULL AND s.content_hash IS NOT NULL;
        END IF;
    END IF;
    IF v_authored IS NOT NULL THEN
        v_observed:=(v_authored->>'observed_at_utc_seconds')::bigint;
    END IF;
    RETURN jsonb_build_object('authored',v_authored,'captured',v_captured,
        'captured_hash',v_captured_hash,'observed_at_utc_seconds',v_observed);
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.commit_source_policy_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_policy JSONB;v_context TEXT;v_kind TEXT;v_key TEXT;v_status TEXT;v_group TEXT;
    v_expected BIGINT;v_revision BIGINT;v_current BIGINT;v_sha TEXT;v_principal TEXT;
    v_result JSONB;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_old pipeline.source_policy_receipts_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Source policy input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;v_policy:=v_req->'policy';
    v_context:='topic|'||(v_policy#>>'{scope,site_key}')||'|'||(v_policy#>>'{scope,topic_key}');
    v_kind:=v_policy#>>'{source,kind}';v_key:=v_policy#>>'{source,key}';
    v_status:=v_policy->>'status';v_group:=v_policy#>>'{authority,independence_group_key}';
    IF v_tenant IS NULL OR v_policy#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_kind,'') NOT IN ('authored','captured')
       OR (v_kind='authored' AND coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$')
       OR (v_kind='captured' AND (coalesce(v_key,'') NOT LIKE 'https://%' OR octet_length(v_key)>4096))
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_status,'') NOT IN ('enabled','withdrawn')
       OR coalesce(v_policy#>>'{authority,authority_class}','') NOT IN
           ('primary_authority','delegated_authority','official_publisher','editorial','agency','forum','unknown')
       OR jsonb_typeof(v_policy#>'{authority,trust_level}') IS DISTINCT FROM 'number'
       OR coalesce(v_policy#>>'{authority,trust_level}','') !~ '^[0-9]+$'
       OR (v_policy#>>'{authority,trust_level}')::numeric NOT BETWEEN 0 AND 5
       OR (v_status='enabled' AND v_group IS NULL)
       OR (v_group IS NOT NULL AND (octet_length(v_group) NOT BETWEEN 1 AND 512 OR btrim(v_group)<>v_group))
       OR jsonb_typeof(v_policy->'freshness_ttl_days') IS DISTINCT FROM 'number'
       OR coalesce(v_policy->>'freshness_ttl_days','') !~ '^[0-9]+$'
       OR (v_policy->>'freshness_ttl_days')::numeric NOT BETWEEN 1 AND 4294967295
       OR jsonb_typeof(v_policy->'reason') IS DISTINCT FROM 'string'
       OR octet_length(v_policy->>'reason') NOT BETWEEN 1 AND 4096
       OR btrim(v_policy->>'reason')<>v_policy->>'reason'
       OR jsonb_typeof(v_req->'expected_revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_policy->'revision') IS DISTINCT FROM 'number'
       OR coalesce(v_req->>'expected_revision','') !~ '^[0-9]+$'
       OR coalesce(v_policy->>'revision','') !~ '^[0-9]+$'
       OR (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_policy->>'revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Source policy scope or decision denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;v_revision:=(v_policy->>'revision')::bigint;
    IF v_revision<>v_expected+1 THEN RAISE EXCEPTION 'Source policy revision invalid' USING ERRCODE='AV005'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'evidence.source_policy.commit',
        'postgres_store','postgres.evidence.source_policy.commit','evidence.source_policy_commit');
    SELECT policy_principal_id INTO v_principal FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant
          AND pipeline.site_architect_policy_context_matches_v1(context_key,v_context,v_tenant);
    IF v_principal IS NULL THEN RAISE EXCEPTION 'Source policy principal unavailable' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('source-policy|'||v_context||'|'||v_kind||'|'||
        encode(public.digest(v_key,'sha256'),'hex'),0));
    IF EXISTS(SELECT 1 FROM kb.source_policy_revisions_v1
        WHERE context_key=v_context AND source_kind=v_kind
          AND source_key_hash=public.digest(v_key,'sha256') AND source_key<>v_key)
    THEN RAISE EXCEPTION 'Source policy identity collision' USING ERRCODE='AV003'; END IF;
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_old FROM pipeline.source_policy_receipts_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_old.dispatch_key IS DISTINCT FROM p_dispatch OR v_old.input_sha256 IS DISTINCT FROM v_sha
           OR v_old.context_key IS DISTINCT FROM v_context OR v_old.source_kind IS DISTINCT FROM v_kind
           OR v_old.source_key IS DISTINCT FROM v_key OR v_old.revision IS DISTINCT FROM v_revision
        THEN RAISE EXCEPTION 'Source policy receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        IF v_kind='authored' THEN
            IF NOT EXISTS(SELECT 1 FROM kb.authored_source_snapshots_v1
                WHERE context_key=v_context AND source_key=v_key)
            THEN RAISE EXCEPTION 'Authored policy source missing' USING ERRCODE='P0002'; END IF;
        ELSE
            -- Only an actually registered capture in this topic can acquire a
            -- policy. The final origin, not a redirected request, is the key.
            IF NOT EXISTS(SELECT 1 FROM pipeline.raw_source_registration_receipts_v1 r
                JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
                WHERE r.tenant_id=v_tenant AND b.tenant_id=v_tenant
                  AND r.context_key=v_context AND r.final_url=v_key
                  AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant))
            THEN RAISE EXCEPTION 'Captured policy source missing' USING ERRCODE='P0002'; END IF;
        END IF;
        SELECT coalesce(max(revision),0) INTO v_current FROM kb.source_policy_revisions_v1
            WHERE context_key=v_context AND source_kind=v_kind
          AND source_key_hash=public.digest(v_key,'sha256') AND source_key=v_key;
        IF v_current<>v_expected THEN RAISE EXCEPTION 'Source policy revision conflict' USING ERRCODE='AV005'; END IF;
        INSERT INTO kb.source_policy_revisions_v1(context_key,source_kind,source_key,revision,policy_doc,recorded_by)
            VALUES(v_context,v_kind,v_key,v_revision,v_policy,v_principal);
        INSERT INTO pipeline.source_policy_receipts_v1
            (run_id,instance,dispatch_key,input_sha256,context_key,source_kind,source_key,revision)
            VALUES(p_run,p_instance,p_dispatch,v_sha,v_context,v_kind,v_key,v_revision);
    END IF;
    SELECT jsonb_build_object('policy',policy_doc,'recorded_by',recorded_by,
        'recorded_at_utc_seconds',floor(extract(epoch FROM recorded_at))::bigint) INTO v_result
        FROM kb.source_policy_revisions_v1
        WHERE context_key=v_context AND source_kind=v_kind
          AND source_key_hash=public.digest(v_key,'sha256') AND source_key=v_key AND revision=v_revision
          AND policy_doc=v_policy AND recorded_by=v_principal;
    IF v_result IS NULL THEN RAISE EXCEPTION 'Source policy receipt invalid' USING ERRCODE='AV003'; END IF;
    RETURN v_result;
END;
$$;

COMMIT;
