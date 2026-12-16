-- Exact @2 durable attempt/recovery capability. The existing @1 entry
-- point cannot admit @2. No grants, installations or production effects.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.begin_web_crawl_effect_v2(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_parent_run TEXT,
    p_child_run TEXT,p_dispatch TEXT,p_parent BYTEA,p_source BYTEA,p_claim BOOLEAN)
RETURNS TABLE(state TEXT,send_permit UUID,result BYTEA,result_hash TEXT,
    allowed_hosts TEXT[],max_response_bytes INTEGER,max_redirects SMALLINT,
    timeout_seconds SMALLINT,max_pages SMALLINT,max_depth SMALLINT,
    max_total_bytes INTEGER,max_total_seconds SMALLINT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE g RECORD;b RECORD;a RECORD;receipt RECORD;policy RECORD;
    v_parent JSONB;v_node JSONB;v_req JSONB;v_ref JSONB;
    v_artifact TEXT;v_sha TEXT;v_source_sha TEXT;v_nonce UUID;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.web_owner_worker_identity_v1()
       OR p_claim IS NULL OR p_tenant IS NULL
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR NOT has_function_privilege(session_user,
          'pipeline.begin_web_owner_effect_v1(uuid,text,text,text,text,text,text,bytea,bytea)','EXECUTE')
       OR NOT has_function_privilege(session_user,
          'pipeline.confirm_web_owner_effect_v1(text,uuid,bytea)','EXECUTE')
       OR p_run IS NULL OR p_instance IS NULL OR length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent_run IS NULL OR length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_child_run IS NULL OR length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_source IS NULL OR octet_length(p_source) NOT BETWEEN 1 AND 524288 THEN
        RAISE EXCEPTION 'Web owner identity or input denied' USING ERRCODE='AV001';
    END IF;
    -- Only the canonical @2 envelope is accepted at this SQL boundary.
    -- The native owner is responsible for strict typed/canonical JSON,
    -- archive/History attestation, and policy validation before COMMIT.
    v_req:=convert_from(p_source,'UTF8')::jsonb;
    v_ref:=v_req->'resume_from';
    IF jsonb_typeof(v_req) IS DISTINCT FROM 'object'
       OR jsonb_typeof(v_req->'crawl') IS DISTINCT FROM 'object'
       OR v_req#>>'{crawl,seed,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_ref IS NULL
       OR jsonb_typeof(v_ref) NOT IN ('null','object')
    THEN RAISE EXCEPTION 'Web crawl @2 request denied' USING ERRCODE='AV001'; END IF;
    IF (SELECT count(*) FROM jsonb_object_keys(v_req))<>2
    THEN RAISE EXCEPTION 'Web crawl @2 request fields denied' USING ERRCODE='AV001'; END IF;
    IF jsonb_typeof(v_ref)='object' THEN
        IF (SELECT count(*) FROM jsonb_object_keys(v_ref))<>2
           OR EXISTS (SELECT 1 FROM unnest(ARRAY['dispatch_key','result_content_hash']) k
               WHERE jsonb_typeof(v_ref->k) IS DISTINCT FROM 'string'
                  OR v_ref->>k !~ '^[0-9a-f]{64}$')
        THEN RAISE EXCEPTION 'Web crawl @2 reference denied' USING ERRCODE='AV001'; END IF;
    END IF;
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
       OR (v_parent #> '{plan,allowed_effects}') @> '["web.site.crawl_and_persist"]'::jsonb IS DISTINCT FROM TRUE
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
            WHERE n->>'instance'=p_instance)<>1 THEN
        RAISE EXCEPTION 'Web parent plan denied' USING ERRCODE='AV001';
    END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_artifact:=v_node->'inputs'->'seed'->>'artifact';
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM '{"id":"web.site.crawl","revision":2}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["web.site.crawl_and_persist"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM
          jsonb_build_object('seed',jsonb_build_object('source','external','artifact',v_artifact))
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'web.public_fetch.owner'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM
          '{"id":"web.crawl_seed","revision":2}'::jsonb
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
        -- Never infer @2 from an old attempt with missing revision.
        IF a.tenant_id<>p_tenant OR a.operation_id<>'web.site.crawl'
           OR a.operation_revision IS DISTINCT FROM 2
           OR a.parent_run<>p_parent_run
           OR a.child_run<>p_child_run OR a.dispatch_key<>p_dispatch
           OR a.source_sha256<>v_source_sha OR a.started_by<>session_user THEN
            RAISE EXCEPTION 'Web attempt identity conflict' USING ERRCODE='AV001';
        END IF;
        SELECT * INTO receipt FROM pipeline.web_owner_receipts_v1 WHERE dispatch_key=p_dispatch;
        IF FOUND THEN
            IF receipt.confirmed_by IS DISTINCT FROM session_user THEN
                RAISE EXCEPTION 'Web receipt identity conflict' USING ERRCODE='AV001'; END IF;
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
    -- A recovery probe never issues governance, claims a permit, or
    -- requires an active egress policy. Hold the same transaction locks
    -- across preflight and claim; another attempt can never win the gap.
    IF NOT p_claim THEN
        RETURN QUERY SELECT 'unclaimed'::text,NULL::uuid,NULL::bytea,NULL::text,
            NULL::text[],NULL::integer,NULL::smallint,NULL::smallint,NULL::smallint,
            NULL::smallint,NULL::integer,NULL::smallint;
        RETURN;
    END IF;
    IF jsonb_typeof(v_ref)='object' THEN
        IF NOT has_function_privilege(session_user,
            'pipeline.read_web_crawl_checkpoint_v2(uuid,text,text,text,bytea,bytea)','EXECUTE')
        THEN RAISE EXCEPTION 'Web crawl checkpoint capability denied' USING ERRCODE='AV001'; END IF;
        -- Recheck the scoped immutable SQL receipt before issuing a permit.
        -- Native History/archive verification remains a separate prerequisite.
        PERFORM 1 FROM pipeline.read_web_crawl_checkpoint_v2(
            p_run,p_instance,p_tenant,p_parent_run,p_parent,p_source);
    END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,b.context_key,'web.site.crawl_and_persist');
    SELECT p.* INTO policy FROM pipeline.web_owner_policies_v1 p
        WHERE p.role_name=session_user AND p.tenant_id=p_tenant AND p.context_key=b.context_key
        AND p.operation_id='web.site.crawl'
        AND p.expires_at>clock_timestamp()+make_interval(secs=>p.max_total_seconds)
        AND b.expires_at>clock_timestamp()+make_interval(secs=>p.max_total_seconds)
        FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Web egress policy denied' USING ERRCODE='AV001'; END IF;
    INSERT INTO pipeline.web_owner_attempts_v1
        (run_id,instance_id,tenant_id,operation_id,operation_revision,parent_run,child_run,dispatch_key,source_sha256,policy_snapshot)
        VALUES(p_run,p_instance,p_tenant,'web.site.crawl',2,p_parent_run,p_child_run,p_dispatch,v_source_sha,to_jsonb(policy))
        RETURNING send_nonce INTO v_nonce;
    RETURN QUERY SELECT 'started'::text,v_nonce,NULL::bytea,NULL::text,policy.allowed_hosts,
        policy.max_response_bytes,policy.max_redirects,policy.timeout_seconds,
        policy.max_pages,policy.max_depth,policy.max_total_bytes,policy.max_total_seconds;
END;
$$;

REVOKE ALL ON FUNCTION pipeline.begin_web_crawl_effect_v2(UUID,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA,BOOLEAN) FROM PUBLIC;

COMMIT;
