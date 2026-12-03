-- Independent Web owner, using the existing V2 business authority and
-- exact server-History governance. DBA provisions per-operation egress
-- policy; no additional per-request human approval or Start mechanism.
-- No roles, grants, production configuration or live requests are issued.
BEGIN;
SET LOCAL lock_timeout = '5s';

CREATE TABLE pipeline.web_owner_policies_v1 (
    role_name NAME NOT NULL,
    tenant_id TEXT NOT NULL CHECK (length(tenant_id) BETWEEN 1 AND 128 AND tenant_id=btrim(tenant_id)),
    operation_id TEXT NOT NULL CHECK (operation_id IN ('web.public_page.fetch','web.site.crawl')),
    allowed_hosts TEXT[] NOT NULL CHECK (cardinality(allowed_hosts) BETWEEN 1 AND 16
        AND array_position(allowed_hosts,NULL) IS NULL),
    max_response_bytes INTEGER NOT NULL CHECK (max_response_bytes BETWEEN 1 AND 2097152),
    max_redirects SMALLINT NOT NULL CHECK (max_redirects BETWEEN 0 AND 5),
    timeout_seconds SMALLINT NOT NULL CHECK (timeout_seconds BETWEEN 1 AND 30),
    max_pages SMALLINT NOT NULL CHECK (max_pages BETWEEN 1 AND 64),
    max_depth SMALLINT NOT NULL CHECK (max_depth BETWEEN 0 AND 8),
    max_total_bytes INTEGER NOT NULL CHECK (max_total_bytes BETWEEN 1 AND 16777216),
    max_total_seconds SMALLINT NOT NULL CHECK (max_total_seconds BETWEEN 1 AND 300),
    expires_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY(role_name,tenant_id,operation_id),
    CHECK (operation_id<>'web.public_page.fetch' OR (max_pages=1 AND max_depth=0))
);

CREATE TABLE pipeline.web_owner_attempts_v1 (
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance_id TEXT NOT NULL CHECK (length(instance_id) BETWEEN 1 AND 128),
    tenant_id TEXT NOT NULL,
    operation_id TEXT NOT NULL CHECK (operation_id IN ('web.public_page.fetch','web.site.crawl')),
    parent_run TEXT NOT NULL REFERENCES pipeline.operation_dag_run_governance_v2(parent_workflow_run_id),
    child_run TEXT NOT NULL CHECK (length(child_run) BETWEEN 1 AND 128),
    dispatch_key TEXT NOT NULL UNIQUE CHECK (dispatch_key ~ '^[0-9a-f]{64}$'),
    source_sha256 TEXT NOT NULL CHECK (source_sha256 ~ '^[0-9a-f]{64}$'),
    policy_snapshot JSONB NOT NULL CHECK (jsonb_typeof(policy_snapshot)='object'),
    send_nonce UUID NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    started_by NAME NOT NULL DEFAULT session_user,
    started_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(run_id,instance_id)
);

CREATE TABLE pipeline.web_owner_receipts_v1 (
    dispatch_key TEXT PRIMARY KEY REFERENCES pipeline.web_owner_attempts_v1(dispatch_key),
    result_bytes BYTEA NOT NULL CHECK (octet_length(result_bytes) BETWEEN 1 AND 524288),
    result_sha256 TEXT GENERATED ALWAYS AS (encode(public.digest(result_bytes,'sha256'),'hex')) STORED,
    confirmed_by NAME NOT NULL DEFAULT session_user,
    confirmed_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

REVOKE ALL ON pipeline.web_owner_policies_v1,pipeline.web_owner_attempts_v1,
    pipeline.web_owner_receipts_v1 FROM PUBLIC;
ALTER TABLE pipeline.web_owner_policies_v1 ENABLE ROW LEVEL SECURITY;
ALTER TABLE pipeline.web_owner_attempts_v1 ENABLE ROW LEVEL SECURITY;
ALTER TABLE pipeline.web_owner_receipts_v1 ENABLE ROW LEVEL SECURITY;

-- Only administrative configuration can change policy. The owner LOGIN
-- must not have direct table DML or any business/governance issuance right.
CREATE FUNCTION pipeline.web_owner_worker_identity_v1()
RETURNS BOOLEAN LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT pipeline.one_step_is_separate_login_v1()
       AND NOT EXISTS (
         SELECT 1 FROM unnest(ARRAY[
           'pipeline.web_owner_policies_v1','pipeline.web_owner_attempts_v1',
           'pipeline.web_owner_receipts_v1','pipeline.operation_dag_business_runs_v1',
           'pipeline.operation_dag_run_governance_v2',
           'pipeline.operation_dag_external_source_attestations_v1',
           'pipeline.operation_dag_one_step_request_grants_v1',
           'pipeline.operation_dag_one_step_request_approvals_v1'
         ]) AS t(rel)
         WHERE has_any_column_privilege(session_user,t.rel,'INSERT')
            OR has_any_column_privilege(session_user,t.rel,'UPDATE')
            OR has_table_privilege(session_user,t.rel,'DELETE')
            OR has_table_privilege(session_user,t.rel,'TRUNCATE'))
       AND NOT has_any_column_privilege(session_user,'pipeline.web_owner_attempts_v1','SELECT')
       AND NOT has_any_column_privilege(session_user,'pipeline.web_owner_receipts_v1','SELECT')
$$;

-- Policy is independently provisioned by a DBA, not a worker or
-- governance issuer. Even a mistaken relation GRANT must not permit an
-- ordinary LOGIN to provision or expand its own egress authority.
CREATE FUNCTION pipeline.guard_web_owner_policy_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles r WHERE r.rolname=session_user
        AND (r.rolsuper OR r.rolcreaterole)) THEN
        RAISE EXCEPTION 'Web policy requires independent DBA provisioning' USING ERRCODE='AV001';
    END IF;
    IF TG_OP='TRUNCATE' THEN
        RAISE EXCEPTION 'Web policies cannot be truncated' USING ERRCODE='AV001';
    ELSIF TG_OP='DELETE' THEN
        RETURN OLD;
    END IF;
    IF NEW.expires_at<=clock_timestamp()
       OR NOT EXISTS (SELECT 1 FROM pipeline.tenant_role_ownership own
          WHERE own.role_name=NEW.role_name AND own.tenant_id=NEW.tenant_id) THEN
        RAISE EXCEPTION 'Web policy tenant or expiration denied' USING ERRCODE='AV001';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER web_owner_policy_dba BEFORE INSERT OR UPDATE OR DELETE
    ON pipeline.web_owner_policies_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_web_owner_policy_v1();
CREATE TRIGGER web_owner_policy_no_truncate BEFORE TRUNCATE
    ON pipeline.web_owner_policies_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_web_owner_policy_v1();

-- An immutable attempt is a committed authorization to make one external
-- effect. A missing receipt after that point is UNKNOWN, not permission to
-- send again. No delete, reset, replacement or replay of the send nonce.
CREATE FUNCTION pipeline.guard_web_owner_append_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'Web attempt/receipt is immutable' USING ERRCODE='AV001';
END;
$$;
CREATE TRIGGER web_owner_attempt_immutable BEFORE UPDATE OR DELETE
    ON pipeline.web_owner_attempts_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_web_owner_append_v1();
CREATE TRIGGER web_owner_attempt_no_truncate BEFORE TRUNCATE
    ON pipeline.web_owner_attempts_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_web_owner_append_v1();
CREATE TRIGGER web_owner_receipt_immutable BEFORE UPDATE OR DELETE
    ON pipeline.web_owner_receipts_v1 FOR EACH ROW EXECUTE FUNCTION pipeline.guard_web_owner_append_v1();
CREATE TRIGGER web_owner_receipt_no_truncate BEFORE TRUNCATE
    ON pipeline.web_owner_receipts_v1 FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_web_owner_append_v1();

CREATE FUNCTION pipeline.begin_web_owner_effect_v1(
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

CREATE FUNCTION pipeline.confirm_web_owner_effect_v1(
    p_dispatch TEXT,p_nonce UUID,p_result BYTEA)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE a RECORD;receipt RECORD;v_sha TEXT;
BEGIN
    IF NOT pipeline.web_owner_worker_identity_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_dispatch IS NULL OR p_nonce IS NULL
       OR p_result IS NULL OR octet_length(p_result) NOT BETWEEN 1 AND 524288 THEN
        RAISE EXCEPTION 'Web receipt identity denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO a FROM pipeline.web_owner_attempts_v1 WHERE dispatch_key=p_dispatch;
    IF NOT FOUND OR a.started_by<>session_user OR a.send_nonce<>p_nonce
       OR a.tenant_id IS DISTINCT FROM pipeline.current_session_tenant_v1() THEN
        RAISE EXCEPTION 'Web receipt permit denied' USING ERRCODE='AV001';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||a.run_id::text,0));
    SELECT * INTO receipt FROM pipeline.web_owner_receipts_v1 WHERE dispatch_key=p_dispatch;
    IF FOUND THEN
        IF receipt.result_bytes IS DISTINCT FROM p_result OR receipt.confirmed_by<>session_user THEN
            RAISE EXCEPTION 'Web receipt conflict' USING ERRCODE='AV001';
        END IF;
        RETURN receipt.result_sha256;
    END IF;
    INSERT INTO pipeline.web_owner_receipts_v1(dispatch_key,result_bytes)
        VALUES(p_dispatch,p_result) RETURNING result_sha256 INTO v_sha;
    RETURN v_sha;
END;
$$;

REVOKE ALL ON FUNCTION pipeline.web_owner_worker_identity_v1(),
    pipeline.guard_web_owner_append_v1(),pipeline.guard_web_owner_policy_v1(),
    pipeline.begin_web_owner_effect_v1(UUID,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA),
    pipeline.confirm_web_owner_effect_v1(TEXT,UUID,BYTEA) FROM PUBLIC;
COMMIT;
