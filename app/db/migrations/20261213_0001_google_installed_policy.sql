-- Google uses the existing installed Start policy and independent resource policy.
-- Preserve immutable legacy receipts; only exact new node identities can obtain permits.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE pipeline.google_owner_results_v1
    DROP CONSTRAINT google_owner_results_v1_run_id_fkey;
ALTER TABLE pipeline.google_owner_attempts_v1
    ADD COLUMN instance TEXT NOT NULL DEFAULT 'legacy'
        CHECK(octet_length(instance) BETWEEN 1 AND 128),
    DROP CONSTRAINT google_owner_attempts_v1_pkey,
    ADD PRIMARY KEY(run_id,instance);
ALTER TABLE pipeline.google_owner_attempts_v1 ALTER COLUMN instance DROP DEFAULT;
ALTER TABLE pipeline.google_owner_results_v1
    ADD COLUMN instance TEXT NOT NULL DEFAULT 'legacy'
        CHECK(octet_length(instance) BETWEEN 1 AND 128),
    DROP CONSTRAINT google_owner_results_v1_pkey,
    ADD PRIMARY KEY(run_id,instance),
    ADD FOREIGN KEY(run_id,instance) REFERENCES pipeline.google_owner_attempts_v1(run_id,instance);
ALTER TABLE pipeline.google_owner_results_v1 ALTER COLUMN instance DROP DEFAULT;

-- Existing unscoped provider policy rows are retained but are not authority for
-- a new installed-policy site. An administrator must explicitly bind context.
ALTER TABLE pipeline.google_owner_policies_v1
    ADD COLUMN context_key TEXT REFERENCES pipeline.tenant_context_ownership(context_key);
DO $$
DECLARE v_unique NAME;
BEGIN
    SELECT conname INTO STRICT v_unique FROM pg_constraint
      WHERE conrelid='pipeline.google_owner_policies_v1'::regclass AND contype='u';
    EXECUTE format('ALTER TABLE pipeline.google_owner_policies_v1 DROP CONSTRAINT %I',v_unique);
END;
$$;
ALTER TABLE pipeline.google_owner_policies_v1
    ADD UNIQUE NULLS NOT DISTINCT(role_name,tenant_id,context_key,operation_id,resource_sha256);

CREATE FUNCTION pipeline.read_google_owner_authority_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_operation TEXT,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_context TEXT;v_expires TIMESTAMPTZ;v_request JSONB;v_resource JSONB;
    v_effect TEXT;v_schema TEXT;v_policy pipeline.google_owner_policies_v1%ROWTYPE;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Google input bytes denied' USING ERRCODE='AV001'; END IF;
    SELECT context_key,expires_at INTO v_context,v_expires
      FROM pipeline.operation_dag_business_runs_v1
      WHERE run_id=p_run AND tenant_id=v_tenant;
    IF NOT FOUND THEN RAISE EXCEPTION 'Google installed Start missing' USING ERRCODE='AV001'; END IF;
    CASE p_operation
      WHEN 'google.search_console.performance.query' THEN
        v_effect:='google.search_console.performance.read';v_schema:='google.search_console.performance.request';
      WHEN 'google.search_console.url_inspection.inspect' THEN
        v_effect:='google.search_console.url_inspection.read';v_schema:='google.search_console.url_inspection.request';
      WHEN 'google.search_console.sitemaps.list' THEN
        v_effect:='google.search_console.sitemaps.read';v_schema:='google.search_console.sitemaps.request';
      WHEN 'google.search_console.sitemap.submit' THEN
        v_effect:='google.search_console.sitemap.submit';v_schema:='google.search_console.sitemap.submit_request';
      WHEN 'google.analytics_data.report.query' THEN
        v_effect:='google.analytics_data.report.read';v_schema:='google.analytics_data.report.request';
      WHEN 'google.pagespeed.audit' THEN
        v_effect:='google.pagespeed.audit';v_schema:='google.pagespeed.request';
      WHEN 'google.crux.metrics.query' THEN
        v_effect:='google.crux.metrics.read';v_schema:='google.crux.metrics.request';
      ELSE RAISE EXCEPTION 'Google operation denied' USING ERRCODE='AV001';
    END CASE;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,p_operation,'google',v_effect,v_schema);
    -- This owner accepts an authored external request, not a Produced input.
    IF NOT EXISTS(SELECT 1 FROM jsonb_array_elements(convert_from(p_parent,'UTF8')::jsonb#>'{plan,nodes}') n
        WHERE n->>'instance'=p_instance AND n#>>'{inputs,input,source}'='external')
    THEN RAISE EXCEPTION 'Google external input required' USING ERRCODE='AV001'; END IF;
    v_request:=convert_from(p_input,'UTF8')::jsonb;
    CASE p_operation
      WHEN 'google.analytics_data.report.query' THEN v_resource:=v_request->'property_id';
      WHEN 'google.pagespeed.audit' THEN v_resource:=v_request->'url';
      WHEN 'google.crux.metrics.query' THEN v_resource:=v_request->'target';
      ELSE v_resource:=v_request->'property';
    END CASE;
    SELECT * INTO v_policy FROM pipeline.google_owner_policies_v1 p
      WHERE p.role_name=session_user AND p.tenant_id=v_tenant AND p.context_key=v_context
        AND p.operation_id=p_operation AND p.resource=v_resource
        AND p.expires_at>clock_timestamp()+make_interval(secs=>p.timeout_seconds)
        AND v_expires>clock_timestamp()+make_interval(secs=>p.timeout_seconds)
      FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Google context/resource policy denied' USING ERRCODE='AV001'; END IF;
    RETURN jsonb_build_object(
        'tenant_id',v_tenant,'context_key',v_context,'run_id',p_run::text,
        'parent_run_id',p_parent_run,'instance',p_instance,'operation_id',p_operation,
        'input_sha256',encode(public.digest(p_input,'sha256'),'hex'),
        'policy_id',v_policy.policy_id,'resource',v_resource,
        'max_response_bytes',v_policy.max_response_bytes,'timeout_seconds',v_policy.timeout_seconds);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_google_owner_authority_v2(UUID,TEXT,BYTEA,TEXT,BYTEA,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.begin_google_owner_v2(
    p_run UUID,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT,p_parent BYTEA,
    p_operation TEXT,p_input BYTEA,p_authority JSONB,p_instance TEXT)
RETURNS TABLE(send_permit UUID,result_bytes BYTEA,result_sha256 TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_authority JSONB;v_attempt pipeline.google_owner_attempts_v1%ROWTYPE;v_input_sha TEXT;
BEGIN
    IF p_child_run IS NULL OR octet_length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Google execution identity denied' USING ERRCODE='AV001'; END IF;
    v_authority:=pipeline.read_google_owner_authority_v2(
        p_run,p_parent_run,p_parent,p_operation,p_input,p_instance);
    IF p_authority IS DISTINCT FROM v_authority
    THEN RAISE EXCEPTION 'Google authority changed' USING ERRCODE='AV001'; END IF;
    v_input_sha:=encode(public.digest(p_input,'sha256'),'hex');
    -- Shared exact Start verification has acquired the canonical run locks.
    SELECT * INTO v_attempt FROM pipeline.google_owner_attempts_v1 a WHERE a.run_id=p_run AND a.instance=p_instance;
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
            LEFT JOIN pipeline.google_owner_results_v1 r ON r.run_id=a.run_id AND r.instance=a.instance
            WHERE a.run_id=p_run AND a.instance=p_instance;
        RETURN;
    END IF;
    INSERT INTO pipeline.google_owner_attempts_v1(run_id,instance,parent_run,child_run,dispatch_key,authority,input_sha256)
        VALUES(p_run,p_instance,p_parent_run,p_child_run,p_dispatch,v_authority,v_input_sha)
        RETURNING * INTO v_attempt;
    RETURN QUERY SELECT v_attempt.send_nonce,NULL::bytea,NULL::text;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.begin_google_owner_v2(UUID,TEXT,TEXT,TEXT,BYTEA,TEXT,BYTEA,JSONB,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.confirm_google_owner_v2(
    p_run UUID,p_dispatch TEXT,p_nonce UUID,p_result BYTEA,p_instance TEXT)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_attempt pipeline.google_owner_attempts_v1%ROWTYPE;v_result JSONB;v_sha TEXT;v_old BYTEA;
BEGIN
    IF NOT pipeline.one_step_is_separate_login_v1() OR p_nonce IS NULL
       OR p_result IS NULL OR octet_length(p_result) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Google completion denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    SELECT * INTO v_attempt FROM pipeline.google_owner_attempts_v1 a WHERE a.run_id=p_run AND a.instance=p_instance;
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
      FROM pipeline.google_owner_results_v1 r WHERE r.run_id=p_run AND r.instance=p_instance;
    IF FOUND THEN
        IF v_old IS DISTINCT FROM p_result
        THEN RAISE EXCEPTION 'Google completion replay differs' USING ERRCODE='AV001'; END IF;
        RETURN v_sha;
    END IF;
    INSERT INTO pipeline.google_owner_results_v1(run_id,instance,result_bytes)
        VALUES(p_run,p_instance,p_result) RETURNING result_sha256 INTO v_sha;
    RETURN v_sha;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.confirm_google_owner_v2(UUID,TEXT,UUID,BYTEA,TEXT) FROM PUBLIC;

-- No alternate production grant-based entrypoint after cutover.
DROP FUNCTION pipeline.begin_google_owner_v1(UUID,TEXT,TEXT,TEXT,BYTEA,TEXT,BYTEA,JSONB);
DROP FUNCTION pipeline.confirm_google_owner_v1(UUID,TEXT,UUID,BYTEA);
DROP FUNCTION pipeline.read_google_owner_authority_v1(UUID,TEXT,BYTEA,TEXT,BYTEA);
COMMIT;
