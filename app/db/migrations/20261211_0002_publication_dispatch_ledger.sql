-- Generalize the existing publication ledger to individual DAG dispatches.
-- Preserve every historical receipt, identity, nonce and timestamp. Legacy
-- one-step records have no stored instance; they fence their entire old run.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE pipeline.publishing_owner_attempts_v1 ADD COLUMN instance TEXT
    CHECK(instance IS NULL OR octet_length(instance) BETWEEN 1 AND 128);
CREATE UNIQUE INDEX publishing_owner_run_instance_v1
    ON pipeline.publishing_owner_attempts_v1(run_id,instance) WHERE instance IS NOT NULL;
ALTER TABLE pipeline.publishing_owner_results_v1 ADD COLUMN dispatch_key TEXT;

-- Schema-only backfill under the migration transaction's exclusive lock.
-- The immutable byte payload and confirmation metadata are not modified.
ALTER TABLE pipeline.publishing_owner_results_v1 DISABLE TRIGGER publishing_owner_result_immutable;
UPDATE pipeline.publishing_owner_results_v1 r SET dispatch_key=a.dispatch_key
    FROM pipeline.publishing_owner_attempts_v1 a WHERE a.run_id=r.run_id;
ALTER TABLE pipeline.publishing_owner_results_v1 ENABLE TRIGGER publishing_owner_result_immutable;
ALTER TABLE pipeline.publishing_owner_results_v1 ALTER COLUMN dispatch_key SET NOT NULL;
ALTER TABLE pipeline.publishing_owner_results_v1 DROP CONSTRAINT publishing_owner_results_v1_run_id_fkey;
ALTER TABLE pipeline.publishing_owner_results_v1 DROP CONSTRAINT publishing_owner_results_v1_pkey;
ALTER TABLE pipeline.publishing_owner_attempts_v1 DROP CONSTRAINT publishing_owner_attempts_v1_pkey;
ALTER TABLE pipeline.publishing_owner_attempts_v1 ADD PRIMARY KEY(run_id,dispatch_key);
ALTER TABLE pipeline.publishing_owner_results_v1 ADD PRIMARY KEY(run_id,dispatch_key);
ALTER TABLE pipeline.publishing_owner_results_v1 ADD FOREIGN KEY(run_id,dispatch_key)
    REFERENCES pipeline.publishing_owner_attempts_v1(run_id,dispatch_key);

CREATE OR REPLACE FUNCTION pipeline.require_site_media_start_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_operation TEXT,p_sources JSONB)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();v_parent JSONB;
    v_node JSONB;v_payload JSONB;v_bytes BYTEA;v_input JSONB;
    v_site TEXT;v_effect TEXT;v_schema TEXT;v_instance TEXT;v_artifact TEXT;
BEGIN
    IF v_tenant IS NULL OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR jsonb_typeof(p_sources) IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Site media identity denied' USING ERRCODE='AV001'; END IF;
    CASE p_operation
        WHEN 'media.asset.inspect' THEN
            v_effect:='publication.media.inspect';v_schema:='media.asset.inspect_request';
        WHEN 'media.asset.materialize' THEN
            v_effect:='publication.media.materialize';v_schema:='media.asset.materialize_request';
        ELSE RAISE EXCEPTION 'Site media operation denied' USING ERRCODE='AV001';
    END CASE;
    v_instance:=p_sources->>'instance';
    v_payload:=p_sources#>'{ports,input}';
    IF p_sources IS DISTINCT FROM jsonb_build_object('instance',v_instance,
            'ports',jsonb_build_object('input',v_payload))
       OR v_instance IS NULL OR octet_length(v_instance) NOT BETWEEN 1 AND 128
       OR jsonb_typeof(v_payload) IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_payload) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Site media exact input denied' USING ERRCODE='AV001'; END IF;
    IF EXISTS(SELECT 1 FROM jsonb_array_elements(v_payload) b
         WHERE jsonb_typeof(b) IS DISTINCT FROM 'number'
            OR b::text !~ '^[0-9]{1,3}$' OR b::text::integer>255)
    THEN RAISE EXCEPTION 'Site media input bytes denied' USING ERRCODE='AV001'; END IF;
    SELECT decode(string_agg(lpad(to_hex(b::text::integer),2,'0'),'' ORDER BY ord),'hex')
        INTO v_bytes FROM jsonb_array_elements(v_payload) WITH ORDINALITY AS x(b,ord);
    v_input:=convert_from(v_bytes,'UTF8')::jsonb;
    v_site:='site|'||(v_input#>>'{site,site_key}');
    IF v_input#>>'{site,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM site.site_project_revisions_v1 r
            JOIN pipeline.tenant_context_ownership o ON o.context_key=r.site_context
            WHERE r.site_context=v_site AND o.tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Site media registered site denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF jsonb_typeof(v_parent#>'{plan,nodes}') IS DISTINCT FROM 'array'
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
           WHERE n->>'instance'=v_instance)<>1
    THEN RAISE EXCEPTION 'Site media exact instance denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=v_instance;
    v_artifact:=v_node#>>'{inputs,input,artifact}';
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,v_bytes,v_instance,v_site,p_operation,'publication_runtime',
        v_effect,v_schema,2,2);
    RETURN jsonb_build_object('tenant_id',v_tenant,'context_key',v_site,
        'run_id',p_run::text,'parent_run_id',p_parent_run,'operation_id',p_operation,
        'source_payload_hashes',jsonb_build_object(v_artifact,encode(public.digest(v_bytes,'sha256'),'hex')),
        'command_hash',encode(public.digest(convert_to('{}','UTF8'),'sha256'),'hex'),'site_media',TRUE);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_site_media_start_v2(uuid,text,bytea,text,jsonb) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.begin_publishing_owner_v1(
    p_run UUID,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT,p_parent BYTEA,p_operation TEXT,p_sources JSONB)
RETURNS TABLE(authority JSONB,send_permit UUID,result_bytes BYTEA,result_sha256 TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_authority JSONB;v_attempt pipeline.publishing_owner_attempts_v1%ROWTYPE;
    v_policy pipeline.web_owner_policies_v1%ROWTYPE;v_seconds INTEGER;v_instance TEXT;
BEGIN
    IF p_child_run IS NULL OR octet_length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Publishing execution identity denied' USING ERRCODE='AV001'; END IF;
    IF p_operation IN ('media.asset.inspect','media.asset.materialize') THEN
        v_authority:=pipeline.require_site_media_start_v2(p_run,p_parent_run,p_parent,p_operation,p_sources);
        v_instance:=p_sources->>'instance';
    ELSE
        v_authority:=pipeline.require_publishing_start_v1(p_run,p_parent_run,p_parent,p_operation,p_sources);
        v_instance:=convert_from(p_parent,'UTF8')::jsonb#>>'{plan,nodes,0,instance}';
    END IF;
    IF v_instance IS NULL OR octet_length(v_instance) NOT BETWEEN 1 AND 128
    THEN RAISE EXCEPTION 'Publishing instance denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO v_attempt FROM pipeline.publishing_owner_attempts_v1 a
        WHERE a.run_id=p_run AND (a.instance=v_instance OR a.instance IS NULL);
    IF FOUND THEN
        IF v_attempt.parent_run IS DISTINCT FROM p_parent_run
           OR v_attempt.child_run IS DISTINCT FROM p_child_run
           OR v_attempt.dispatch_key IS DISTINCT FROM p_dispatch
           OR (v_attempt.authority - 'browser_egress') IS DISTINCT FROM v_authority
           OR v_attempt.started_by<>session_user
        THEN RAISE EXCEPTION 'Publishing attempt identity differs' USING ERRCODE='AV001'; END IF;
        RETURN QUERY SELECT v_attempt.authority,NULL::uuid,r.result_bytes,r.result_sha256
            FROM pipeline.publishing_owner_attempts_v1 a
            LEFT JOIN pipeline.publishing_owner_results_v1 r
                ON r.run_id=a.run_id AND r.dispatch_key=a.dispatch_key
            WHERE a.run_id=p_run AND a.dispatch_key=p_dispatch;
        RETURN;
    END IF;
    -- Only a DBA-provisioned existing Web egress policy can authorize this
    -- owner. Caller-controlled input is not a network admission.
    IF p_operation='quality.browser.observe' THEN
        SELECT * INTO v_policy FROM pipeline.web_owner_policies_v1 p
        WHERE p.role_name=session_user
          AND p.tenant_id=v_authority->>'tenant_id'
          AND p.operation_id='quality.browser.observe'
          AND p.expires_at>clock_timestamp() FOR SHARE;
        IF FOUND THEN
            v_seconds:=LEAST(v_policy.timeout_seconds,v_policy.max_total_seconds,
                floor(extract(epoch FROM v_policy.expires_at-clock_timestamp()))::integer);
            IF v_seconds>0 THEN
                v_authority:=v_authority||jsonb_build_object('browser_egress',jsonb_build_object(
                    'allowed_hosts',v_policy.allowed_hosts,
                    'max_response_bytes',LEAST(v_policy.max_response_bytes,v_policy.max_total_bytes),
                    'max_redirects',v_policy.max_redirects,'timeout_seconds',v_seconds));
            END IF;
        END IF;
    END IF;
    INSERT INTO pipeline.publishing_owner_attempts_v1(run_id,instance,parent_run,child_run,dispatch_key,authority)
        VALUES(p_run,v_instance,p_parent_run,p_child_run,p_dispatch,v_authority) RETURNING * INTO v_attempt;
    RETURN QUERY SELECT v_authority,v_attempt.send_nonce,NULL::bytea,NULL::text;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.begin_publishing_owner_v1(UUID,TEXT,TEXT,TEXT,BYTEA,TEXT,JSONB) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.confirm_publishing_owner_v1(
    p_run UUID,p_dispatch TEXT,p_nonce UUID,p_result BYTEA)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_attempt pipeline.publishing_owner_attempts_v1%ROWTYPE;v_result JSONB;v_sha TEXT;v_old BYTEA;
BEGIN
    IF NOT pipeline.one_step_is_separate_login_v1() OR p_nonce IS NULL
       OR p_result IS NULL OR octet_length(p_result) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Publishing completion denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    SELECT * INTO v_attempt FROM pipeline.publishing_owner_attempts_v1 a
        WHERE a.run_id=p_run AND a.dispatch_key=p_dispatch;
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
        FROM pipeline.publishing_owner_results_v1 r WHERE r.run_id=p_run AND r.dispatch_key=p_dispatch;
    IF FOUND THEN
        IF v_old IS DISTINCT FROM p_result
        THEN RAISE EXCEPTION 'Publishing completion replay differs' USING ERRCODE='AV001'; END IF;
        RETURN v_sha;
    END IF;
    INSERT INTO pipeline.publishing_owner_results_v1(run_id,dispatch_key,result_bytes)
        VALUES(p_run,p_dispatch,p_result) RETURNING result_sha256 INTO v_sha;
    RETURN v_sha;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.confirm_publishing_owner_v1(UUID,TEXT,UUID,BYTEA) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.resolve_media_library_material_v1(p_ref JSONB,p_site TEXT,p_tenant TEXT)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE v_run UUID;v_dispatch TEXT;v_result JSONB;v_output JSONB;v_payload BYTEA;v_manifest JSONB;
BEGIN
    IF jsonb_typeof(p_ref) IS DISTINCT FROM 'object'
       OR coalesce(p_ref->>'run_id','') COLLATE "C" !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
       OR coalesce(p_ref->>'dispatch_key','') COLLATE "C" !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Media materialization reference denied' USING ERRCODE='AV006'; END IF;
    v_run:=(p_ref->>'run_id')::uuid;v_dispatch:=p_ref->>'dispatch_key';
    SELECT convert_from(r.result_bytes,'UTF8')::jsonb INTO v_result
    FROM pipeline.publishing_owner_attempts_v1 a
    JOIN pipeline.publishing_owner_results_v1 r ON r.run_id=a.run_id AND r.dispatch_key=a.dispatch_key
    WHERE a.run_id=v_run AND a.dispatch_key=v_dispatch
      AND a.authority->>'tenant_id'=p_tenant AND a.authority->>'context_key'=p_site
      AND a.authority->>'operation_id'='media.asset.materialize'
      AND a.authority->>'run_id'=v_run::text
      AND r.confirmed_by=a.started_by;
    IF NOT FOUND THEN RAISE EXCEPTION 'Confirmed scoped media materialization unavailable' USING ERRCODE='AV006'; END IF;
    v_output:=v_result#>'{outputs,output}';
    IF v_result->>'dispatch_execution_key' IS DISTINCT FROM v_dispatch
       OR v_output#>>'{schema,id}' IS DISTINCT FROM 'media.asset.manifest'
       OR v_output#>>'{schema,revision}' IS DISTINCT FROM '1'
       OR v_output#>>'{scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_output#>>'{scope,run_id}' IS DISTINCT FROM v_run::text
       OR jsonb_typeof(v_result->'outputs') IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_result->'outputs'))<>1
       OR jsonb_typeof(v_result->'receipt_bytes') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_result->'receipt_bytes')=0
       OR jsonb_typeof(v_output->'payload') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_output->'payload') NOT BETWEEN 1 AND 16384
    THEN RAISE EXCEPTION 'Media owner receipt invalid' USING ERRCODE='AV003'; END IF;
    IF EXISTS(SELECT 1 FROM jsonb_array_elements(v_output->'payload') b
         WHERE jsonb_typeof(b) IS DISTINCT FROM 'number'
            OR b::text !~ '^[0-9]{1,3}$' OR b::text::integer>255)
    THEN RAISE EXCEPTION 'Media owner receipt bytes invalid' USING ERRCODE='AV003'; END IF;
    SELECT decode(string_agg(lpad(to_hex(b::text::integer),2,'0'),'' ORDER BY ord),'hex')
        INTO v_payload FROM jsonb_array_elements(v_output->'payload') WITH ORDINALITY AS x(b,ord);
    v_manifest:=convert_from(v_payload,'UTF8')::jsonb;
    RETURN jsonb_build_object('reference',p_ref,'manifest',v_manifest);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.resolve_media_library_material_v1(jsonb,text,text) FROM PUBLIC;

COMMIT;
