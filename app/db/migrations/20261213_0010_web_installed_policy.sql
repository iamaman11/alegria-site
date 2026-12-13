-- Web owner uses the existing installed Start and context-bound egress policy.
-- Retain immutable receipts, but no unscoped legacy policy can authorize a new Web effect.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE pipeline.web_owner_policies_v1
    ADD COLUMN context_key TEXT REFERENCES pipeline.tenant_context_ownership(context_key),
    DROP CONSTRAINT web_owner_policies_v1_pkey,
    ADD UNIQUE NULLS NOT DISTINCT(role_name,tenant_id,context_key,operation_id);

-- PDF is a distinct typed operation under the same public HTTPS policy.
-- Attempts preserve the exact operation; no second egress grant is required.
ALTER TABLE pipeline.web_owner_attempts_v1
    DROP CONSTRAINT web_owner_attempts_v1_operation_id_check,
    ADD CONSTRAINT web_owner_attempts_v1_operation_id_check
        CHECK (operation_id IN ('web.public_page.fetch','web.public_pdf.fetch',
            'web.site.crawl','monitoring.availability.observe'));

CREATE OR REPLACE FUNCTION pipeline.guard_web_owner_policy_v1()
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
       OR (NEW.operation_id IN ('web.public_page.fetch','web.site.crawl','monitoring.availability.observe')
           AND (NEW.context_key IS NULL OR NOT EXISTS(
               SELECT 1 FROM pipeline.tenant_context_ownership o
               WHERE o.context_key=NEW.context_key AND o.tenant_id=NEW.tenant_id)))
       OR (NEW.operation_id='quality.browser.observe' AND NEW.context_key IS NOT NULL)
       OR NOT EXISTS (SELECT 1 FROM pipeline.tenant_role_ownership own
          WHERE own.role_name=NEW.role_name AND own.tenant_id=NEW.tenant_id) THEN
        RAISE EXCEPTION 'Web policy tenant or expiration denied' USING ERRCODE='AV001';
    END IF;
    RETURN NEW;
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
        WHEN 'web.public_pdf.fetch' THEN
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
        SELECT * INTO g FROM pipeline.operation_dag_run_governance_v2
            WHERE parent_workflow_run_id=p_parent_run AND canonical_run_id=p_run;
        IF NOT FOUND OR NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,b.context_key,
            b.parent_workflow_id,p_parent_run,b.plan_hash,v_sha,FALSE)
        THEN RAISE EXCEPTION 'Web exact historical governance denied' USING ERRCODE='AV001'; END IF;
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
        (run_id,instance_id,tenant_id,operation_id,parent_run,child_run,dispatch_key,source_sha256,policy_snapshot)
        VALUES(p_run,p_instance,p_tenant,p_operation,p_parent_run,p_child_run,p_dispatch,v_source_sha,to_jsonb(policy))
        RETURNING send_nonce INTO v_nonce;
    RETURN QUERY SELECT 'started'::text,v_nonce,NULL::bytea,NULL::text,policy.allowed_hosts,
        policy.max_response_bytes,policy.max_redirects,policy.timeout_seconds,
        policy.max_pages,policy.max_depth,policy.max_total_bytes,policy.max_total_seconds;
END;
$$;

REVOKE ALL ON FUNCTION pipeline.begin_web_owner_effect_v1(UUID,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA) FROM PUBLIC;

-- Extend the current workspace-scoped registration fence to exact PDF receipts.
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
       AND a.operation_id IN ('web.public_page.fetch','web.public_pdf.fetch','web.site.crawl');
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
        -- The exact immutable source hash below binds context_key as well
        -- as the other selector fields; read_raw_source_capture_v1 already
        -- checks the target context against the independent Start authority.
        IF r.tenant_id<>p_tenant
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
    IF c.capture_operation IN ('web.public_page.fetch','web.public_pdf.fetch') THEN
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
    IF c.capture_operation IN ('web.public_page.fetch','web.public_pdf.fetch') THEN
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
       OR (CASE WHEN c.capture_operation='web.public_pdf.fetch' THEN
            p.raw_html IS NOT NULL OR p.raw_html_bytes IS NOT NULL
            OR lower(btrim(split_part(p.content_type,';',1))) IS DISTINCT FROM 'application/pdf'
            OR p.status_code IS DISTINCT FROM 200
            OR v_page->>'body_bytes' IS NULL
            OR v_page->>'snapshot_key' IS NULL OR v_page->>'evidence_key' IS NULL
            OR p.content->'archive' IS DISTINCT FROM jsonb_build_object(
                'snapshot_key',v_page->'snapshot_key','evidence_key',v_page->'evidence_key',
                'content_hash',v_page->'content_hash','body_bytes',v_page->'body_bytes')
          ELSE p.raw_html IS NULL OR octet_length(p.raw_html) NOT BETWEEN 1 AND 2097152
            OR p.raw_html_bytes IS DISTINCT FROM octet_length(p.raw_html)
            OR p.raw_html_bytes::text IS DISTINCT FROM v_page->>'body_bytes'
          END)
       OR p.source_observation->>'capture_dispatch_key' IS DISTINCT FROM v_input->>'capture_dispatch_key'
       OR p.source_observation->>'capture_sha256' IS DISTINCT FROM c.capture_sha256
       OR p.source_observation->>'registration_dispatch_key' IS DISTINCT FROM p_dispatch
    THEN RAISE EXCEPTION 'Raw source persisted snapshot differs from capture' USING ERRCODE='AV001'; END IF;
    SELECT coalesce(array_agg(s.id ORDER BY s.section_order,s.id),ARRAY[]::bigint[])
        INTO v_sections FROM raw.sections s WHERE s.page_id=p_page_id;
    IF (c.capture_operation='web.public_pdf.fetch' AND cardinality(v_sections)=0)
       OR EXISTS (SELECT 1 FROM raw.sections s WHERE s.page_id=p_page_id
            AND (s.xmin IS DISTINCT FROM pg_current_xact_id()::xid
              OR s.tenant_id IS DISTINCT FROM p_tenant
              OR s.content_hash IS NULL OR s.content_hash !~ '^[0-9a-f]{64}$'))
    THEN RAISE EXCEPTION 'Raw source persisted sections denied' USING ERRCODE='AV001'; END IF;
    INSERT INTO pipeline.raw_source_registration_receipts_v1 AS rr
        (run_id,instance_id,tenant_id,parent_run,child_run,dispatch_key,source_sha256,
         capture_dispatch_key,capture_sha256,page_id,section_ids,final_url)
    VALUES(p_run,p_instance,p_tenant,p_parent_run,p_child_run,p_dispatch,v_source_sha,
           v_input->>'capture_dispatch_key',c.capture_sha256,p_page_id,v_sections,v_final_url)
    RETURNING rr.* INTO r;
    RETURN QUERY SELECT r.receipt_id,r.page_id,r.section_ids,r.final_url;
END;
$$;


COMMIT;
