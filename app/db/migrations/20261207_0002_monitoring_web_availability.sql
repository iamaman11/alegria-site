-- Monitoring probes use the existing Web owner authority and immutable ledger.
-- No new grant, worker, transport, or live external request.
BEGIN;
SET LOCAL lock_timeout = '5s';

ALTER TABLE pipeline.web_owner_policies_v1
    DROP CONSTRAINT web_owner_policies_v1_operation_id_check,
    ADD CONSTRAINT web_owner_policies_v1_operation_id_check
        CHECK (operation_id IN ('web.public_page.fetch','web.site.crawl','quality.browser.observe','monitoring.availability.observe')),
    ADD CONSTRAINT web_owner_availability_single_page
        CHECK (operation_id<>'monitoring.availability.observe' OR (max_pages=1 AND max_depth=0));
ALTER TABLE pipeline.web_owner_attempts_v1
    DROP CONSTRAINT web_owner_attempts_v1_operation_id_check,
    ADD CONSTRAINT web_owner_attempts_v1_operation_id_check
        CHECK (operation_id IN ('web.public_page.fetch','web.site.crawl','monitoring.availability.observe'));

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
    SELECT * INTO g FROM pipeline.operation_dag_run_governance_v2
        WHERE parent_workflow_run_id=p_parent_run AND canonical_run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'Web governance missing' USING ERRCODE='P0002'; END IF;
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run;
    v_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    v_source_sha:=encode(public.digest(p_source,'sha256'),'hex');
    IF g.issued_by=session_user OR b.issued_by=session_user OR g.issued_by=b.issued_by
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

REVOKE ALL ON FUNCTION pipeline.begin_web_owner_effect_v1(UUID,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA) FROM PUBLIC;
COMMIT;
