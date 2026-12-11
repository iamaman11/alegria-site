-- Physical media uses the same installed site policy as the authored library.
-- Existing publishing ledger, file store, narrow LOGIN and confirmation stay unchanged.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE OR REPLACE FUNCTION pipeline.require_site_architect_single_external_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,
    p_context TEXT,p_operation TEXT,p_owner TEXT,p_effect TEXT,p_schema TEXT,
    p_operation_revision INTEGER,p_schema_revision INTEGER)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_parent JSONB;v_node JSONB;v_artifact TEXT;v_source JSONB;v_binding JSONB;
    v_port TEXT:=CASE WHEN p_operation='planning.site_plan.commit' THEN 'changes' ELSE 'input' END;
BEGIN
    IF v_tenant IS NULL OR p_run IS NULL OR p_instance IS NULL
       OR coalesce(p_operation_revision,0)<1 OR coalesce(p_schema_revision,0)<1
       OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Installed policy node identity denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent#>>'{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent#>>'{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR jsonb_typeof(v_parent#>'{plan,nodes}') IS DISTINCT FROM 'array'
       OR ((v_parent#>'{plan,allowed_effects}') @> jsonb_build_array(p_effect)) IS DISTINCT FROM TRUE
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
           WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'Installed policy exact parent denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_binding:=v_node->'inputs'->v_port;
    v_artifact:=v_binding->>'artifact';
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM jsonb_build_object('id',p_operation,'revision',p_operation_revision)
       OR v_node->'permitted_effects' IS DISTINCT FROM jsonb_build_array(p_effect)
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object(v_port,v_binding)
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM p_owner
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
    THEN RAISE EXCEPTION 'Installed policy exact node denied' USING ERRCODE='AV001'; END IF;
    IF v_binding->>'source'='external' THEN
        SELECT jsonb_agg(get_byte(p_input,idx) ORDER BY idx) INTO v_source
            FROM generate_series(0,octet_length(p_input)-1) AS bytes(idx);
        IF v_binding IS DISTINCT FROM jsonb_build_object('source','external','artifact',v_artifact)
           OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM jsonb_build_object('id',p_schema,'revision',p_schema_revision)
           OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent#>'{plan,scope}'
           OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM v_source
        THEN RAISE EXCEPTION 'Installed policy exact External input denied' USING ERRCODE='AV001'; END IF;
    ELSIF v_binding->>'source'='produced' THEN
        IF has_function_privilege(session_user,'pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb)','EXECUTE')
           OR NOT EXISTS(SELECT 1 FROM pipeline.site_architect_produced_inputs_v1 a
               WHERE a.run_id=p_run AND a.instance=p_instance AND a.port=v_port
                 AND a.tenant_id=v_tenant
                 AND a.context_key=(SELECT context_key FROM pipeline.operation_dag_business_runs_v1
                                    WHERE run_id=p_run AND tenant_id=v_tenant)
                 AND a.parent_run=p_parent_run
                 AND a.parent_sha256=encode(public.digest(p_parent,'sha256'),'hex')
                 AND a.schema_id=p_schema AND a.schema_revision=p_schema_revision
                 AND a.input_sha256=encode(public.digest(p_input,'sha256'),'hex')
                 AND a.recorded_by<>session_user
                 AND v_binding=jsonb_build_object('source','produced',
                     'producer',a.producer_evidence->>'producer','port',a.producer_evidence->>'port',
                     'artifact',a.producer_evidence->>'artifact_id'))
        THEN RAISE EXCEPTION 'Installed policy exact Produced input evidence denied' USING ERRCODE='AV001'; END IF;
    ELSE RAISE EXCEPTION 'Installed policy input delivery denied' USING ERRCODE='AV001';
    END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,p_context,p_effect);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_site_architect_single_external_v2(uuid,text,bytea,bytea,text,text,text,text,text,text,integer,integer) FROM PUBLIC;

-- One implementation of exact node, input and policy verification. Existing
-- V1 operations keep their schema; only explicit new revisions opt into V2.
CREATE OR REPLACE FUNCTION pipeline.require_site_architect_single_external_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,
    p_context TEXT,p_operation TEXT,p_owner TEXT,p_effect TEXT,p_schema TEXT)
RETURNS VOID LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
    SELECT pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,p_context,p_operation,p_owner,p_effect,p_schema,1,1)
$$;

CREATE FUNCTION pipeline.require_site_media_start_v2(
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
    v_payload:=p_sources->'input';
    IF (SELECT count(*) FROM jsonb_object_keys(p_sources))<>1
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
    -- The existing publication ledger has one record per canonical run.
    -- Do not silently admit two physical media effects into that ledger.
    IF jsonb_typeof(v_parent#>'{plan,nodes}') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_parent#>'{plan,nodes}')<>1
    THEN RAISE EXCEPTION 'Site media requires one independent node' USING ERRCODE='AV001'; END IF;
    v_node:=v_parent#>'{plan,nodes,0}';v_instance:=v_node->>'instance';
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
    v_policy pipeline.web_owner_policies_v1%ROWTYPE;v_seconds INTEGER;
BEGIN
    IF p_child_run IS NULL OR octet_length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Publishing execution identity denied' USING ERRCODE='AV001'; END IF;
    IF p_operation IN ('media.asset.inspect','media.asset.materialize') THEN
        v_authority:=pipeline.require_site_media_start_v2(p_run,p_parent_run,p_parent,p_operation,p_sources);
    ELSE
        v_authority:=pipeline.require_publishing_start_v1(p_run,p_parent_run,p_parent,p_operation,p_sources);
    END IF;
    SELECT * INTO v_attempt FROM pipeline.publishing_owner_attempts_v1 a WHERE a.run_id=p_run;
    IF FOUND THEN
        IF v_attempt.parent_run IS DISTINCT FROM p_parent_run
           OR v_attempt.child_run IS DISTINCT FROM p_child_run
           OR v_attempt.dispatch_key IS DISTINCT FROM p_dispatch
           OR (v_attempt.authority - 'browser_egress') IS DISTINCT FROM v_authority
           OR v_attempt.started_by<>session_user
        THEN RAISE EXCEPTION 'Publishing attempt identity differs' USING ERRCODE='AV001'; END IF;
        RETURN QUERY SELECT v_attempt.authority,NULL::uuid,r.result_bytes,r.result_sha256
            FROM pipeline.publishing_owner_attempts_v1 a
            LEFT JOIN pipeline.publishing_owner_results_v1 r ON r.run_id=a.run_id
            WHERE a.run_id=p_run;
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
    INSERT INTO pipeline.publishing_owner_attempts_v1(run_id,parent_run,child_run,dispatch_key,authority)
        VALUES(p_run,p_parent_run,p_child_run,p_dispatch,v_authority) RETURNING * INTO v_attempt;
    RETURN QUERY SELECT v_authority,v_attempt.send_nonce,NULL::bytea,NULL::text;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.begin_publishing_owner_v1(UUID,TEXT,TEXT,TEXT,BYTEA,TEXT,JSONB) FROM PUBLIC;

COMMIT;
