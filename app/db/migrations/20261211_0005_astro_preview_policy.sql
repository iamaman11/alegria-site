-- Private Astro preview uses the existing exact node and dispatch fence.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE OR REPLACE FUNCTION pipeline.require_site_media_start_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_operation TEXT,p_sources JSONB)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();v_parent JSONB;
    v_node JSONB;v_payload JSONB;v_bytes BYTEA;v_input JSONB;
    v_site TEXT;v_effect TEXT;v_schema TEXT;v_instance TEXT;v_artifact TEXT;v_revision INTEGER:=2;
BEGIN
    IF v_tenant IS NULL OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR jsonb_typeof(p_sources) IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Site media identity denied' USING ERRCODE='AV001'; END IF;
    CASE p_operation
        WHEN 'media.asset.inspect' THEN
            v_effect:='publication.media.inspect';v_schema:='media.asset.inspect_request';
        WHEN 'media.asset.materialize' THEN
            v_effect:='publication.media.materialize';v_schema:='media.asset.materialize_request';
        WHEN 'media.asset.rendition' THEN
            v_effect:='publication.media.rendition';v_schema:='media.asset.rendition_request';v_revision:=1;
        WHEN 'publishing.preview.build' THEN
            v_effect:='publication.preview.build';v_schema:='publishing.preview.build_request';v_revision:=1;
        WHEN 'publishing.preview.read' THEN
            v_effect:='publication.preview.read';v_schema:='publishing.preview.read_request';v_revision:=1;
        WHEN 'quality.browser.observe_private' THEN
            v_effect:='publication.browser.observe_private';v_schema:='quality.browser.private_request';v_revision:=1;
        WHEN 'publishing.release.prepare' THEN
            v_effect:='publication.release.prepare';v_schema:='publishing.release.prepare_request';v_revision:=1;
        WHEN 'publishing.release.check_astro' THEN
            v_effect:='publication.release.check_astro';v_schema:='publishing.release.astro_check_request';v_revision:=1;
        WHEN 'publishing.release.deliver_astro' THEN
            v_effect:='publication.deliver';v_schema:='publishing.release.astro_admission';v_revision:=1;
        WHEN 'publishing.release.verify_astro' THEN
            v_effect:='publication.readback';v_schema:='publishing.release.astro_delivery';v_revision:=1;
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
    IF p_operation='publishing.release.verify_astro' THEN
        v_site:='site|'||(v_input#>>'{admission,request,prepared,scope,site_key}');
        IF v_input#>>'{admission,request,prepared,scope,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Astro verification tenant denied' USING ERRCODE='AV001'; END IF;
    ELSIF p_operation='publishing.release.deliver_astro' THEN
        v_site:='site|'||(v_input#>>'{request,prepared,scope,site_key}');
        IF v_input#>>'{request,prepared,scope,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Astro delivery tenant denied' USING ERRCODE='AV001'; END IF;
    ELSIF p_operation='publishing.release.check_astro' THEN
        v_site:='site|'||(v_input#>>'{prepared,scope,site_key}');
        IF v_input#>>'{prepared,scope,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Astro release tenant denied' USING ERRCODE='AV001'; END IF;
    ELSIF p_operation='quality.browser.observe_private' THEN
        v_site:='site|'||(v_input#>>'{page,scope,site_key}');
        IF v_input#>>'{page,scope,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Private Astro browser tenant denied' USING ERRCODE='AV001'; END IF;
    ELSIF p_operation IN ('publishing.preview.build','publishing.preview.read','publishing.release.prepare') THEN
        v_site:='site|'||(v_input#>>'{scope,site_key}');
        IF v_input#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Private Astro tenant denied' USING ERRCODE='AV001'; END IF;
    ELSE
        v_site:='site|'||(v_input#>>'{site,site_key}');
        IF v_input#>>'{site,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Site media tenant denied' USING ERRCODE='AV001'; END IF;
    END IF;
    IF coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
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
        v_effect,v_schema,v_revision,v_revision);
    RETURN jsonb_build_object('tenant_id',v_tenant,'context_key',v_site,
        'run_id',p_run::text,'parent_run_id',p_parent_run,'operation_id',p_operation,
        'source_payload_hashes',jsonb_build_object(v_artifact,encode(public.digest(v_bytes,'sha256'),'hex')),
        'command_hash',encode(public.digest(convert_to('{}','UTF8'),'sha256'),'hex'),'site_media',TRUE);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_site_media_start_v2(uuid,text,bytea,text,jsonb) FROM PUBLIC;

-- The installed stage-8 owner distinguishes initial execution from
-- reconciliation without returning a second send authorization.
DROP FUNCTION pipeline.begin_publishing_owner_v1(UUID,TEXT,TEXT,TEXT,BYTEA,TEXT,JSONB);
CREATE FUNCTION pipeline.begin_publishing_owner_v1(
    p_run UUID,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT,p_parent BYTEA,p_operation TEXT,p_sources JSONB)
RETURNS TABLE(authority JSONB,send_permit UUID,result_bytes BYTEA,result_sha256 TEXT,reconcile_only BOOLEAN)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_authority JSONB;v_attempt pipeline.publishing_owner_attempts_v1%ROWTYPE;
    v_policy pipeline.web_owner_policies_v1%ROWTYPE;v_seconds INTEGER;v_instance TEXT;
BEGIN
    IF p_child_run IS NULL OR octet_length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Publishing execution identity denied' USING ERRCODE='AV001'; END IF;
    IF p_operation IN ('media.asset.inspect','media.asset.materialize','media.asset.rendition','publishing.preview.build','publishing.preview.read','quality.browser.observe_private','publishing.release.prepare','publishing.release.check_astro','publishing.release.deliver_astro','publishing.release.verify_astro') THEN
        v_authority:=pipeline.require_site_media_start_v2(p_run,p_parent_run,p_parent,p_operation,p_sources);
        v_instance:=p_sources->>'instance';
    ELSIF p_operation='quality.browser.observe' THEN
        v_authority:=pipeline.require_publishing_start_v1(p_run,p_parent_run,p_parent,p_operation,p_sources);
        v_instance:=convert_from(p_parent,'UTF8')::jsonb#>>'{plan,nodes,0,instance}';
    ELSE
        RAISE EXCEPTION 'Superseded or unknown Publishing effect denied' USING ERRCODE='AV001';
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
        -- Only these operations have a durable reservation/readback core.
        -- The original nonce can confirm the result, but reconcile_only
        -- explicitly prohibits a new reservation or a provider upload.
        RETURN QUERY SELECT v_attempt.authority,
            CASE WHEN r.result_bytes IS NULL AND p_operation IN
                ('publishing.release.deliver_astro','publishing.release.verify_astro')
                THEN v_attempt.send_nonce ELSE NULL::uuid END,
            r.result_bytes,r.result_sha256,
            (r.result_bytes IS NULL AND p_operation IN
                ('publishing.release.deliver_astro','publishing.release.verify_astro'))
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
    RETURN QUERY SELECT v_authority,v_attempt.send_nonce,NULL::bytea,NULL::text,FALSE;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.begin_publishing_owner_v1(UUID,TEXT,TEXT,TEXT,BYTEA,TEXT,JSONB) FROM PUBLIC;

COMMIT;
